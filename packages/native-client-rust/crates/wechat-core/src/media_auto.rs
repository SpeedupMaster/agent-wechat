//! Receipt-time hub downloads, independent of API clients and UI visibility.
use super::*;
use wechat_error::codes;

// Keep the existing voice queue readable across daemon upgrades.
const VOICE_PREFIX: &str = "received-voice:";
const MEDIA_PREFIX: &str = "received-media:";
/// Largest Favorites picture downloaded automatically when an item is shown (5 MiB),
/// matching the official client's threshold.
const FAVORITE_IMAGE_AUTO_DOWNLOAD_LIMIT: u64 = 5 * 1024 * 1024;
/// Maximum age (24 hours) of a non-live catch-up message whose attachments are
/// auto-downloaded on native WeChat reconnects without re-fetching old history.
const NATIVE_CATCHUP_AUTO_DOWNLOAD_MAX_AGE_SECS: i64 = 24 * 3_600;

pub(super) fn allow_auto_download_for_origin(
    native_upstream: bool,
    origin: &str,
    wire_created_at: i64,
    now_unix: i64,
) -> bool {
    if origin == "profile_import" {
        return false;
    }
    if !native_upstream || origin == "live" {
        return true;
    }
    wire_created_at > 0
        && now_unix.saturating_sub(wire_created_at) <= NATIVE_CATCHUP_AUTO_DOWNLOAD_MAX_AGE_SECS
}

pub(super) fn advertised_length(plan: &DownloadPlan) -> Option<u64> {
    match plan {
        DownloadPlan::Cdn { descriptor } | DownloadPlan::ChatHistoryCdn { descriptor, .. } => {
            descriptor.expected_bytes
        }
        DownloadPlan::FavoriteCdn { descriptor, .. } => descriptor.expected_bytes,
        DownloadPlan::TpHttp { descriptor } => descriptor.expected_bytes,
        DownloadPlan::Voice { length, .. } => Some(u64::from(*length)),
        DownloadPlan::Sticker { descriptor } => Some(descriptor.expected_bytes),
        _ => None,
    }
}
pub(super) fn allowed(asset: &MediaAsset, limit: u64) -> bool {
    if asset.favorite_id.is_some() {
        if matches!(asset.state.as_str(), "unsupported" | "expired") {
            return false;
        }
        if asset.variant == MediaVariant::Thumbnail {
            return true;
        }
        return asset.kind == MediaKind::Image
            && asset.variant == MediaVariant::Original
            && asset
                .advertised_byte_length
                .is_some_and(|size| size > 0 && size <= FAVORITE_IMAGE_AUTO_DOWNLOAD_LIMIT);
    }
    if matches!(
        asset.kind,
        MediaKind::Image | MediaKind::Video | MediaKind::Sticker
    ) && asset.variant == MediaVariant::Thumbnail
    {
        return true;
    }
    if asset.kind == MediaKind::Voice {
        return asset.variant == MediaVariant::Normal
            && limit > 0
            && asset
                .advertised_byte_length
                .is_none_or(|size| size > 0 && size <= limit);
    }
    matches!(
        (asset.kind, asset.variant),
        (MediaKind::Image, MediaVariant::Standard) | (MediaKind::Sticker, MediaVariant::Original)
    ) && limit > 0
        && asset
            .advertised_byte_length
            .is_some_and(|size| size > 0 && size <= limit)
}

#[derive(Serialize, Deserialize)]
struct PendingMedia {
    request: MediaTransferRequest,
    attempts: u8,
}

impl Core {
    pub(crate) fn should_auto_download_received_media(
        &self,
        origin: &str,
        wire_created_at: i64,
    ) -> bool {
        let native = self.upstream.kind() == crate::upstream::UpstreamKind::Native;
        let now_unix = i64::try_from(wechat_store::unix_seconds()).unwrap_or(i64::MAX);
        allow_auto_download_for_origin(native, origin, wire_created_at, now_unix)
    }

    pub(crate) fn queue_received_media(&self, account: &str, message: &str) -> Result<()> {
        let assets = match self.media_assets_for_auto_queue(account, message) {
            Ok(assets) => assets,
            Err(error) => {
                // None has a message-level attachment yet: application messages without media,
                // chat histories, whose items are not downloaded automatically, and upload
                // notices, whose file is queued when it replaces the notice.
                if !codes::UNSUPPORTED_APPLICATION_MEDIA.is(&error)
                    && !codes::CHAT_HISTORY_ITEM_REQUIRED.is(&error)
                    && !codes::FILE_UPLOAD_PENDING.is(&error)
                {
                    self.count_sync(crate::SyncWork::AutoDownloadUnavailable);
                }
                return Ok(());
            }
        };
        for asset in assets {
            if asset.auto_download_allowed != Some(true)
                || (asset.state == "available" && asset.actual_variant == Some(asset.variant))
            {
                continue;
            }
            let prefix = if asset.kind == MediaKind::Voice {
                VOICE_PREFIX
            } else {
                MEDIA_PREFIX
            };
            // The sealed plan binds the source row, chat, server ID and content.
            let key = format!("{prefix}{}", asset.id);
            if self.store.runtime(account, &key)?.is_none() {
                let pending = PendingMedia {
                    request: MediaTransferRequest {
                        message_id: message.into(),
                        asset_id: Some(asset.id),
                        quality: asset.variant,
                    },
                    attempts: 0,
                };
                self.store
                    .put_runtime(account, &key, &serde_json::to_vec(&pending)?)?;
            }
        }
        Ok(())
    }

    /// Whether received media may start transfers now: the daemon is not
    /// stopping and the account is connected, validated by this daemon and not
    /// suspended. Reads only.
    fn received_media_admissible(&self, account: &str) -> Result<bool> {
        Ok(!self.stopping.load(Ordering::SeqCst)
            && !self.media_network_suspended(account)?
            && self.store.runtime(account, "desired")?.as_deref() == Some(b"connected")
            && self
                .store
                .runtime(account, "validated-generation")?
                .as_deref()
                == Some(self.ownership_generation.as_bytes()))
    }

    pub(crate) fn admit_received_media(self: &Arc<Self>, account: &str) -> Result<usize> {
        if !self.received_media_admissible(account)? {
            return Ok(0);
        }
        let mut admitted = 0;
        let mut pending_rows = self.store.runtime_prefix(account, VOICE_PREFIX, 4)?;
        pending_rows.extend(self.store.runtime_prefix(account, MEDIA_PREFIX, 4)?);
        for (key, bytes) in pending_rows {
            let mut pending: PendingMedia = serde_json::from_slice(&bytes)?;
            let message_id = pending.request.message_id.clone();
            let outcome = (|| {
                let asset = self.media_asset(
                    account,
                    pending
                        .request
                        .asset_id
                        .as_deref()
                        .context(codes::INVALID_AUTOMATIC_MEDIA)?,
                )?;
                ensure!(
                    asset.message_id.as_deref() == Some(message_id.as_str())
                        && asset.variant == pending.request.quality,
                    codes::INVALID_AUTOMATIC_MEDIA
                );
                if asset.auto_download_allowed != Some(true) {
                    return Ok(None);
                }
                self.start_automatic_media_transfer(account, pending.request.clone())
                    .map(Some)
            })();
            match outcome {
                Ok(Some(_job)) => {
                    self.count_sync(crate::SyncWork::AutoDownloadAdmitted);
                    self.store.clear_runtime(account, &key)?;
                    admitted += 1;
                }
                Ok(None) => self.store.clear_runtime(account, &key)?,
                Err(error)
                    if error
                        .downcast_ref::<wechat_store::MediaQueueFullError>()
                        .is_some() =>
                {
                    break
                }
                Err(_) => {
                    pending.attempts = pending.attempts.saturating_add(1);
                    if pending.attempts >= 3 {
                        self.count_sync(crate::SyncWork::AutoDownloadUnavailable);
                        self.store.clear_runtime(account, &key)?;
                    } else {
                        self.store
                            .put_runtime(account, &key, &serde_json::to_vec(&pending)?)?;
                    }
                }
            }
        }
        Ok(admitted)
    }

    pub(crate) fn media_network_suspended(&self, account: &str) -> Result<bool> {
        let disconnected =
            self.store.runtime(account, "desired")?.as_deref() == Some(b"disconnected");
        let auto_disabled = self.store.runtime(account, "auto-connect")?.as_deref() == Some(b"0")
            && self
                .store
                .runtime(account, "validated-generation")?
                .as_deref()
                != Some(self.ownership_generation.as_bytes());
        Ok(disconnected || auto_disabled)
    }

    pub(crate) fn start_received_media_worker(self: &Arc<Self>, account: &str) {
        let core = self.clone();
        let account = account.to_owned();
        tokio::spawn(async move {
            let _running = core.loop_running(crate::LoopKind::ReceivedMedia);
            loop {
                let pass = core.loop_pass(crate::LoopKind::ReceivedMedia);
                if core.stopping.load(Ordering::SeqCst) || core.store.account(&account).is_err() {
                    break;
                }
                core.received_media_pass(&account).await;
                drop(pass);
                let sleep_for = if core.upstream.kind() == crate::upstream::UpstreamKind::Native {
                    crate::pacing::jitter_duration_pct(Duration::from_secs(1), 25)
                } else {
                    Duration::from_secs(1)
                };
                tokio::time::sleep(sleep_for).await;
            }
        });
    }

    /// One pass of the received-media worker. Without the account lock it
    /// checks that media is queued and could be admitted, so the pass of an
    /// idle account, or of one that can't start transfers, takes no lock
    /// (#988). Admission checks both again under the lock.
    pub(crate) async fn received_media_pass(self: &Arc<Self>, account: &str) {
        let local = self.clone();
        let id = account.to_owned();
        let ready = tokio::task::spawn_blocking(move || {
            let queued = !local.store.runtime_prefix(&id, VOICE_PREFIX, 1)?.is_empty()
                || !local.store.runtime_prefix(&id, MEDIA_PREFIX, 1)?.is_empty();
            Ok::<_, anyhow::Error>(queued && local.received_media_admissible(&id)?)
        })
        .await;
        if !matches!(ready, Ok(Ok(true))) {
            return;
        }
        if let Ok(guard) = self.lock_account(account).await {
            let local = self.clone();
            let account = account.to_owned();
            let _ = tokio::task::spawn_blocking(move || {
                let _guard = guard;
                local.admit_received_media(&account)
            })
            .await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset(
        kind: MediaKind,
        variant: MediaVariant,
        advertised_byte_length: Option<u64>,
        favorite_id: Option<u32>,
    ) -> MediaAsset {
        MediaAsset {
            id: "asset".into(),
            account_id: "one".into(),
            message_id: favorite_id.is_none().then(|| "msg".into()),
            favorite_id,
            item_id: None,
            kind,
            variant,
            actual_variant: None,
            state: "pending".into(),
            content_type: None,
            byte_length: None,
            advertised_byte_length,
            auto_download_allowed: None,
            sha256: None,
            filename: None,
            expires_at: None,
            reason: None,
            retryable: true,
            job_id: None,
            content_url: None,
            animation_frames: None,
            official_writeback: "pending".into(),
            preview: None,
        }
    }

    #[test]
    fn chat_auto_download_fetches_previews_standard_images_stickers_and_voices_only() {
        let limit = 1024;
        // Thumbnails stay automatic regardless of limit.
        for kind in [MediaKind::Image, MediaKind::Video, MediaKind::Sticker] {
            assert!(allowed(
                &asset(kind, MediaVariant::Thumbnail, None, None),
                0
            ));
            assert!(allowed(
                &asset(kind, MediaVariant::Thumbnail, Some(512), None),
                limit
            ));
        }
        // Standard images and stickers obey limit > 0 and advertised size <= limit.
        assert!(allowed(
            &asset(MediaKind::Image, MediaVariant::Standard, Some(1024), None),
            limit
        ));
        assert!(!allowed(
            &asset(MediaKind::Image, MediaVariant::Standard, Some(1025), None),
            limit
        ));
        assert!(!allowed(
            &asset(MediaKind::Image, MediaVariant::Standard, Some(128), None),
            0
        ));
        assert!(allowed(
            &asset(MediaKind::Sticker, MediaVariant::Original, Some(512), None),
            limit
        ));
        assert!(!allowed(
            &asset(MediaKind::Sticker, MediaVariant::Original, Some(512), None),
            0
        ));
        // Voice notes respect auto_download_max_bytes == 0 and size limits.
        assert!(allowed(
            &asset(MediaKind::Voice, MediaVariant::Normal, Some(256), None),
            limit
        ));
        assert!(!allowed(
            &asset(MediaKind::Voice, MediaVariant::Normal, Some(256), None),
            0
        ));
        assert!(!allowed(
            &asset(MediaKind::Voice, MediaVariant::Encoded, Some(256), None),
            limit
        ));
        // Original photos, videos, and files require explicit on-demand downloads.
        for (kind, variant) in [
            (MediaKind::Image, MediaVariant::Original),
            (MediaKind::Video, MediaVariant::Normal),
            (MediaKind::Video, MediaVariant::Original),
            (MediaKind::File, MediaVariant::Original),
        ] {
            assert!(
                !allowed(&asset(kind, variant, Some(128), None), limit),
                "{kind:?}/{variant:?} must not auto-download"
            );
        }
        // Favorites retain their independent 5 MiB original image policy.
        assert!(allowed(
            &asset(
                MediaKind::Image,
                MediaVariant::Original,
                Some(1024),
                Some(7)
            ),
            0
        ));
        assert!(!allowed(
            &asset(
                MediaKind::Image,
                MediaVariant::Original,
                Some(FAVORITE_IMAGE_AUTO_DOWNLOAD_LIMIT + 1),
                Some(7)
            ),
            limit
        ));
    }

    #[test]
    fn native_auto_download_allows_recent_reconnect_catchup_and_skips_old_or_imported_history() {
        let now = 1_800_000_000;
        let max_age = NATIVE_CATCHUP_AUTO_DOWNLOAD_MAX_AGE_SECS;
        let check = allow_auto_download_for_origin;
        // Imported profile rows never trigger CDN fetches on any upstream.
        assert!(!check(true, "profile_import", now, now));
        assert!(!check(false, "profile_import", now, now));
        // Live messages always allow auto-download.
        assert!(check(true, "live", now - 999_999, now));
        // Recent reconnect catch-up messages (up to 24h old, or slightly ahead on clock skew) allow auto-download.
        assert!(check(true, "catchup", now - 300, now));
        assert!(check(true, "catchup", now - max_age, now));
        assert!(check(true, "catchup", now + 30, now));
        // Old backlog catch-up (>24h) or missing timestamp does not trigger historical CDN bursts on native WeChat.
        assert!(!check(true, "catchup", now - max_age - 1, now));
        assert!(!check(true, "catchup", 0, now));
        // Simulator keeps deterministic synthetic-timestamp behavior.
        assert!(check(false, "catchup", 100, now));
    }
}
