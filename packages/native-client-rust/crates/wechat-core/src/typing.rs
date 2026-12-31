//! Outbound 1:1 typing and voice-recording indicator coordination.
//!
//! WeChat carries typing indicators as one-way long-link frames (`cmdId = 636`)
//! authorized by per-contact tickets from CGI `17849`
//! (`bypinfosynctypingcontactticket`). Ticket state is kept in memory per
//! account (lazily synced on first use and refreshed incrementally on cache
//! miss or ReliableNotify biz 7) so no sidecar migration is required and
//! idle accounts perform no background ticket traffic.
use crate::{
    blocking,
    long_link::{LongLinkTypingFrame, LongLinkTypingOutcome},
    peer_classification::system_peer,
    runtime::{authorization, Core, SessionFence},
    upstream::UpstreamKind,
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};
use ts_rs::TS;
use wechat_error::codes;
use wechat_protocol::typing::{TypingStatus, TypingTicketSyncReply, TICKET_SYNC_SCENE_DEFAULT};

const MAX_THREAD_ID_BYTES: usize = 256;
const MAX_CACHED_TICKETS: usize = 20_000;
const MAX_TICKET_SYNC_PAGES: usize = 16;
const MAX_TYPING_THROTTLE_ENTRIES: usize = 1024;
const TICKET_MISS_REFRESH_COOLDOWN: Duration = Duration::from_secs(300);
const TICKET_NOTICE_REFRESH_COOLDOWN: Duration = Duration::from_secs(15);
const TYPING_REPEAT_THROTTLE: Duration = Duration::from_secs(4);

/// Indicator kind sent to a 1:1 personal contact.
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    Hash,
    Serialize,
    Deserialize,
    TS,
    schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum TypingMode {
    /// Text typing indicator (`对方正在输入...` / `Typing...`).
    #[default]
    Typing,
    /// Voice-recording indicator (`对方正在讲话...` / `Speaking...`).
    Recording,
}

impl TypingMode {
    pub(crate) const fn wire_status(self, active: bool) -> TypingStatus {
        match (self, active) {
            (Self::Typing, true) => TypingStatus::Typing,
            (Self::Typing, false) => TypingStatus::StopTyping,
            (Self::Recording, true) => TypingStatus::Recording,
            (Self::Recording, false) => TypingStatus::StopRecording,
        }
    }
}

/// Request body for setting or clearing a thread's typing indicator.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TypingSendRequest {
    /// True to start or refresh the indicator; false to clear it immediately.
    pub active: bool,
    /// Indicator kind: `typing` (default) or `recording`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub mode: Option<TypingMode>,
}

impl TypingSendRequest {
    /// Resolve the requested mode, defaulting to [`TypingMode::Typing`].
    pub fn resolved_mode(&self) -> TypingMode {
        self.mode.unwrap_or_default()
    }
}

/// Outcome of a best-effort typing indicator request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TypingDeliveryStatus {
    /// The typing frame was written to the active push connection.
    Sent,
    /// WeChat only supports typing indicators on 1:1 personal contacts (not groups, WeCom or system chats).
    UnsupportedThread,
    /// No per-contact typing ticket was issued by WeChat for this peer.
    TicketUnavailable,
    /// The account has no active push long-link connection right now.
    Disconnected,
}

/// Result returned when setting or clearing a thread's typing indicator.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TypingUpdate {
    /// Target conversation ID.
    pub thread_id: String,
    /// Whether the request asked to show (`true`) or clear (`false`) the indicator.
    pub active: bool,
    /// Indicator mode that was requested.
    pub mode: TypingMode,
    /// True when the typing frame was submitted to WeChat.
    pub delivered: bool,
    /// Outcome status explaining delivery or why the request was skipped.
    pub status: TypingDeliveryStatus,
}

/// In-memory per-account typing ticket cache cleared on logout, disconnect or credential change.
#[derive(Default)]
pub(crate) struct AccountTypingCache {
    authorization: Option<[u8; 32]>,
    synckey: u64,
    synced_once: bool,
    last_sync_at: Option<Instant>,
    last_notice_refresh_at: Option<Instant>,
    tickets: HashMap<String, Vec<u8>>,
    last_sent: HashMap<String, (TypingStatus, Instant)>,
}

impl AccountTypingCache {
    fn reset_if_auth_changed(&mut self, auth: &[u8; 32]) {
        if self.authorization.as_ref() != Some(auth) {
            self.authorization = Some(*auth);
            self.synckey = 0;
            self.synced_once = false;
            self.last_sync_at = None;
            self.last_notice_refresh_at = None;
            self.tickets.clear();
            self.last_sent.clear();
        }
    }

    /// Whether to ask for tickets at `now` when a contact has none.
    fn needs_sync(&self, now: Instant) -> bool {
        !self.synced_once
            || self
                .last_sync_at
                .is_none_or(|at| now.duration_since(at) >= TICKET_MISS_REFRESH_COOLDOWN)
    }

    /// Whether a ReliableNotify biz-7 notice should trigger an incremental
    /// refresh at `now`. Accounts that have never synced tickets stay quiet so
    /// idle connections perform no extra background RPCs, and rapid notice
    /// bursts are coalesced within `TICKET_NOTICE_REFRESH_COOLDOWN`.
    fn should_refresh_on_notice(&mut self, now: Instant) -> bool {
        if !self.synced_once {
            return false;
        }
        if self
            .last_notice_refresh_at
            .is_some_and(|at| now.duration_since(at) < TICKET_NOTICE_REFRESH_COOLDOWN)
        {
            return false;
        }
        self.last_notice_refresh_at = Some(now);
        true
    }

    /// Coalesce repeated identical `Typing` or `Recording` frames to the same
    /// peer within `< 4` seconds. Stop frames and mode switches always send.
    fn is_throttled(&self, thread_id: &str, status: TypingStatus, now: Instant) -> bool {
        if !matches!(status, TypingStatus::Typing | TypingStatus::Recording) {
            return false;
        }
        self.last_sent
            .get(thread_id)
            .is_some_and(|(last_status, at)| {
                *last_status == status && now.duration_since(*at) < TYPING_REPEAT_THROTTLE
            })
    }

    fn record_sent(&mut self, thread_id: &str, status: TypingStatus, now: Instant) {
        if matches!(status, TypingStatus::Typing | TypingStatus::Recording) {
            if self.last_sent.len() >= MAX_TYPING_THROTTLE_ENTRIES
                && !self.last_sent.contains_key(thread_id)
            {
                self.last_sent
                    .retain(|_, (_, at)| now.duration_since(*at) < TYPING_REPEAT_THROTTLE);
            }
            if self.last_sent.contains_key(thread_id)
                || self.last_sent.len() < MAX_TYPING_THROTTLE_ENTRIES
            {
                self.last_sent.insert(thread_id.to_owned(), (status, now));
            }
        } else {
            self.last_sent.remove(thread_id);
        }
    }

    fn apply_page(&mut self, reply: TypingTicketSyncReply) {
        if reply.reset {
            self.tickets.clear();
        }
        self.synckey = reply.synckey;
        self.synced_once = true;
        self.last_sync_at = Some(Instant::now());
        for item in reply.items {
            if item.ticket.is_empty() {
                self.tickets.remove(&item.username);
            } else if self.tickets.contains_key(&item.username)
                || self.tickets.len() < MAX_CACHED_TICKETS
            {
                self.tickets.insert(item.username, item.ticket);
            }
        }
    }
}

/// True when `thread_id` has the shape of a 1:1 personal WeChat contact that
/// can receive typing indicators (excludes groups, WeCom, official accounts
/// and built-in system threads).
pub fn is_typing_supported_thread(thread_id: &str) -> bool {
    !thread_id.is_empty()
        && thread_id.len() <= MAX_THREAD_ID_BYTES
        && !thread_id.chars().any(char::is_control)
        && !thread_id.contains('@')
        && !thread_id.starts_with("gh_")
        && !system_peer(thread_id)
}

fn outcome(
    thread_id: &str,
    request: &TypingSendRequest,
    status: TypingDeliveryStatus,
) -> TypingUpdate {
    TypingUpdate {
        thread_id: thread_id.to_owned(),
        active: request.active,
        mode: request.resolved_mode(),
        delivered: status == TypingDeliveryStatus::Sent,
        status,
    }
}

impl Core {
    /// Discard in-memory typing tickets for `account`.
    pub(crate) fn forget_typing(&self, account: &str) {
        if let Ok(mut caches) = self.typing_caches.lock() {
            caches.remove(account);
        }
    }

    /// Incrementally refresh typing tickets when a ReliableNotify biz-7 hint
    /// arrives, but only for accounts that have already used typing indicators.
    pub(crate) async fn refresh_typing_tickets_if_active(
        self: &Arc<Self>,
        account: &str,
        fence: &SessionFence,
        scene: u32,
    ) -> Result<()> {
        let should_refresh = self
            .typing_caches
            .lock()
            .ok()
            .and_then(|mut caches| {
                caches
                    .get_mut(account)
                    .map(|entry| entry.should_refresh_on_notice(Instant::now()))
            })
            .unwrap_or(false);
        if !should_refresh {
            return Ok(());
        }
        self.sync_typing_tickets_fenced(account, fence, scene).await
    }

    fn typing_throttled(
        &self,
        account: &str,
        thread_id: &str,
        status: TypingStatus,
        auth: &[u8; 32],
    ) -> bool {
        self.typing_caches
            .lock()
            .ok()
            .and_then(|mut caches| {
                let cache = caches.get_mut(account)?;
                cache.reset_if_auth_changed(auth);
                Some(cache.is_throttled(thread_id, status, Instant::now()))
            })
            .unwrap_or(false)
    }

    fn note_typing_sent(
        &self,
        account: &str,
        thread_id: &str,
        status: TypingStatus,
        auth: &[u8; 32],
    ) {
        if let Ok(mut caches) = self.typing_caches.lock() {
            let cache = caches.entry(account.to_owned()).or_default();
            cache.reset_if_auth_changed(auth);
            cache.record_sent(thread_id, status, Instant::now());
        }
    }

    /// Send or clear a typing or voice-recording indicator for `thread_id`.
    ///
    /// Best-effort: unsupported chat types, missing tickets and disconnected
    /// push sessions return `Ok(TypingUpdate { delivered: false, .. })` instead
    /// of failing message delivery flows. Unauthenticated or unknown accounts
    /// still return their standard errors.
    pub async fn set_typing(
        self: &Arc<Self>,
        account: &str,
        thread_id: &str,
        request: TypingSendRequest,
    ) -> Result<TypingUpdate> {
        ensure!(
            !thread_id.is_empty()
                && thread_id.len() <= MAX_THREAD_ID_BYTES
                && !thread_id.chars().any(char::is_control),
            codes::INVALID_REQUEST
        );
        let is_simulator = self.upstream.kind() == UpstreamKind::Simulator;
        let preflight_core = self.clone();
        let preflight_account = account.to_owned();
        let (own_username, auth, simulator_disconnected) = blocking(move || {
            preflight_core.store.account(&preflight_account)?;
            let state = preflight_core.account_state(&preflight_account)?;
            let auth = authorization(&state)?;
            let sim_disconnected = is_simulator
                && preflight_core
                    .store
                    .runtime(&preflight_account, "desired")?
                    .as_deref()
                    == Some(b"disconnected");
            Ok((state.own_username.clone(), auth, sim_disconnected))
        })
        .await?;

        if !is_typing_supported_thread(thread_id) || thread_id == own_username {
            return Ok(outcome(
                thread_id,
                &request,
                TypingDeliveryStatus::UnsupportedThread,
            ));
        }

        let mailbox = if is_simulator {
            if simulator_disconnected {
                return Ok(outcome(
                    thread_id,
                    &request,
                    TypingDeliveryStatus::Disconnected,
                ));
            }
            None
        } else {
            let Some(mailbox) = self.long_link(account) else {
                return Ok(outcome(
                    thread_id,
                    &request,
                    TypingDeliveryStatus::Disconnected,
                ));
            };
            Some(mailbox)
        };

        let ticket = match self.resolve_typing_ticket(account, thread_id, &auth).await {
            Ok(Some(ticket)) => ticket,
            Ok(None) => {
                return Ok(outcome(
                    thread_id,
                    &request,
                    TypingDeliveryStatus::TicketUnavailable,
                ));
            }
            Err(error) if crate::runtime::authentication_required(&error) => return Err(error),
            Err(_) => {
                return Ok(outcome(
                    thread_id,
                    &request,
                    TypingDeliveryStatus::Disconnected,
                ));
            }
        };

        let wire_status = request.resolved_mode().wire_status(request.active);
        if self.typing_throttled(account, thread_id, wire_status, &auth) {
            return Ok(outcome(thread_id, &request, TypingDeliveryStatus::Sent));
        }
        if is_simulator {
            let status = match self
                .send_typing_simulator(account, wire_status, thread_id, ticket)
                .await
            {
                Ok(true) => TypingDeliveryStatus::Sent,
                Ok(false) => TypingDeliveryStatus::Disconnected,
                Err(error) if crate::runtime::authentication_required(&error) => return Err(error),
                Err(_) => TypingDeliveryStatus::Disconnected,
            };
            if status == TypingDeliveryStatus::Sent {
                self.note_typing_sent(account, thread_id, wire_status, &auth);
            }
            return Ok(outcome(thread_id, &request, status));
        }

        let Some(mailbox) = mailbox else {
            return Ok(outcome(
                thread_id,
                &request,
                TypingDeliveryStatus::Disconnected,
            ));
        };
        let receiver = thread_id.to_owned();
        let delivery = blocking(move || {
            Ok(mailbox.submit_typing(LongLinkTypingFrame {
                status: wire_status,
                receiver,
                ticket,
            }))
        })
        .await?;
        let status = match delivery {
            LongLinkTypingOutcome::Sent(Ok(())) => TypingDeliveryStatus::Sent,
            LongLinkTypingOutcome::Sent(Err(error))
                if crate::runtime::authentication_required(&error) =>
            {
                return Err(error);
            }
            LongLinkTypingOutcome::Sent(Err(_)) | LongLinkTypingOutcome::NotSent => {
                TypingDeliveryStatus::Disconnected
            }
        };
        if status == TypingDeliveryStatus::Sent {
            self.note_typing_sent(account, thread_id, wire_status, &auth);
        }
        Ok(outcome(thread_id, &request, status))
    }

    async fn resolve_typing_ticket(
        self: &Arc<Self>,
        account: &str,
        thread_id: &str,
        auth: &[u8; 32],
    ) -> Result<Option<Vec<u8>>> {
        let (cached, needs_sync) = {
            let mut caches = self
                .typing_caches
                .lock()
                .map_err(|_| anyhow::anyhow!("typing cache unavailable"))?;
            let cache = caches.entry(account.to_owned()).or_default();
            cache.reset_if_auth_changed(auth);
            if let Some(ticket) = cache.tickets.get(thread_id) {
                (Some(ticket.clone()), false)
            } else {
                (None, cache.needs_sync(Instant::now()))
            }
        };
        if cached.is_some() || !needs_sync {
            return Ok(cached);
        }

        self.session_request(account, "typing_tickets", |fence| async move {
            self.sync_typing_tickets_fenced(account, &fence, TICKET_SYNC_SCENE_DEFAULT)
                .await
        })
        .await?;

        let caches = self
            .typing_caches
            .lock()
            .map_err(|_| anyhow::anyhow!("typing cache unavailable"))?;
        Ok(caches
            .get(account)
            .and_then(|cache| cache.tickets.get(thread_id).cloned()))
    }

    async fn sync_typing_tickets_fenced(
        self: &Arc<Self>,
        account: &str,
        fence: &SessionFence,
        scene: u32,
    ) -> Result<()> {
        for _ in 0..MAX_TICKET_SYNC_PAGES {
            let synckey = {
                let mut caches = self
                    .typing_caches
                    .lock()
                    .map_err(|_| anyhow::anyhow!("typing cache unavailable"))?;
                let cache = caches.entry(account.to_owned()).or_default();
                cache.reset_if_auth_changed(&fence.authorization);
                cache.synckey
            };
            let guard = self.lock_account(account).await?;
            let core = self.clone();
            let owned = account.to_owned();
            let active = fence.clone();
            let reply = blocking(move || {
                let mut permit = crate::account_network::AccountNetworkPermit {
                    guard: Some(guard),
                    runtime: tokio::runtime::Handle::current(),
                };
                let mut state = core.session_state(&owned, &active)?;
                let expected = core
                    .store
                    .runtime(&owned, "account-state")?
                    .context(codes::AUTH_REQUIRED)?;
                let desired = core.store.runtime(&owned, "desired")?;
                let reply = permit.transfer(&core, &owned, || {
                    core.account_upstream(&owned)?
                        .sync_typing_tickets(&mut state, synckey, scene)
                })?;
                core.save_network_state(&owned, &state, &expected, &active, desired.as_deref())?;
                Ok(reply)
            })
            .await?;

            let next_synckey = reply.synckey;
            let has_more = reply.continue_flag != 0 && next_synckey != synckey;
            {
                let mut caches = self
                    .typing_caches
                    .lock()
                    .map_err(|_| anyhow::anyhow!("typing cache unavailable"))?;
                let cache = caches.entry(account.to_owned()).or_default();
                cache.reset_if_auth_changed(&fence.authorization);
                cache.apply_page(reply);
            }
            if !has_more {
                break;
            }
        }
        Ok(())
    }

    async fn send_typing_simulator(
        self: &Arc<Self>,
        account: &str,
        status: TypingStatus,
        receiver: &str,
        ticket: Vec<u8>,
    ) -> Result<bool> {
        let receiver = receiver.to_owned();
        self.session_request(account, "typing", |fence| async move {
            let guard = self.lock_account(account).await?;
            let core = self.clone();
            let owned = account.to_owned();
            let active = fence.clone();
            blocking(move || {
                let mut permit = crate::account_network::AccountNetworkPermit {
                    guard: Some(guard),
                    runtime: tokio::runtime::Handle::current(),
                };
                let mut state = core.session_state(&owned, &active)?;
                let expected = core
                    .store
                    .runtime(&owned, "account-state")?
                    .context(codes::AUTH_REQUIRED)?;
                let desired = core.store.runtime(&owned, "desired")?;
                permit.transfer(&core, &owned, || {
                    core.account_upstream(&owned)?
                        .send_typing_direct(&mut state, status, &receiver, &ticket)
                })?;
                core.save_network_state(&owned, &state, &expected, &active, desired.as_deref())?;
                Ok(true)
            })
            .await
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;
    use wechat_protocol::typing::TypingTicketItem;

    #[test]
    fn thread_support_filters_groups_wecom_official_and_system_peers() {
        assert!(is_typing_supported_thread("wxid_alice_001"));
        assert!(is_typing_supported_thread("sim_mei"));
        assert!(!is_typing_supported_thread(""));
        assert!(!is_typing_supported_thread("123456@chatroom"));
        assert!(!is_typing_supported_thread("999@openim"));
        assert!(!is_typing_supported_thread("999@kefu.openim"));
        assert!(!is_typing_supported_thread("999@im.chatroom"));
        assert!(!is_typing_supported_thread("gh_abcdef123456"));
        assert!(!is_typing_supported_thread("filehelper"));
        assert!(!is_typing_supported_thread("weixin"));
        assert!(!is_typing_supported_thread("bad\npeer"));
    }

    #[test]
    fn typing_mode_maps_to_expected_wire_statuses() {
        assert_eq!(TypingMode::Typing.wire_status(true), TypingStatus::Typing);
        assert_eq!(
            TypingMode::Typing.wire_status(false),
            TypingStatus::StopTyping
        );
        assert_eq!(
            TypingMode::Recording.wire_status(true),
            TypingStatus::Recording
        );
        assert_eq!(
            TypingMode::Recording.wire_status(false),
            TypingStatus::StopRecording
        );
    }

    #[test]
    fn ticket_cache_resets_on_auth_change_and_handles_removals() {
        let mut cache = AccountTypingCache::default();
        let auth_a = [0x11; 32];
        let auth_b = [0x22; 32];
        cache.reset_if_auth_changed(&auth_a);
        cache.apply_page(TypingTicketSyncReply {
            continue_flag: 0,
            synckey: 10,
            reset: false,
            items: vec![TypingTicketItem {
                username: "wxid_peer".into(),
                ticket: vec![1, 2, 3],
                sub_type: 0,
            }],
        });
        assert_eq!(cache.synckey, 10);
        assert_eq!(cache.tickets.get("wxid_peer").unwrap(), &[1, 2, 3]);

        // Empty ticket removes entry.
        cache.apply_page(TypingTicketSyncReply {
            continue_flag: 0,
            synckey: 11,
            reset: false,
            items: vec![TypingTicketItem {
                username: "wxid_peer".into(),
                ticket: Vec::new(),
                sub_type: 0,
            }],
        });
        assert!(cache.tickets.is_empty());

        // Reset flag discards prior entries before applying new page.
        cache.tickets.insert("wxid_old".into(), vec![9]);
        cache.apply_page(TypingTicketSyncReply {
            continue_flag: 0,
            synckey: 12,
            reset: true,
            items: vec![TypingTicketItem {
                username: "wxid_new".into(),
                ticket: vec![7],
                sub_type: 0,
            }],
        });
        assert!(!cache.tickets.contains_key("wxid_old"));
        assert_eq!(cache.tickets.get("wxid_new").unwrap(), &[7]);

        // Credential change wipes cache and synckey.
        cache.reset_if_auth_changed(&auth_b);
        assert_eq!(cache.synckey, 0);
        assert!(!cache.synced_once);
        assert!(cache.tickets.is_empty());
    }

    #[test]
    fn a_contact_without_a_ticket_is_asked_about_again_after_the_cooldown() {
        let mut cache = AccountTypingCache::default();
        assert!(cache.needs_sync(Instant::now()));
        cache.apply_page(TypingTicketSyncReply {
            continue_flag: 0,
            synckey: 1,
            reset: false,
            items: Vec::new(),
        });
        let synced = cache.last_sync_at.unwrap();
        let almost = TICKET_MISS_REFRESH_COOLDOWN - Duration::from_millis(1);
        assert!(!cache.needs_sync(synced + almost));
        assert!(cache.needs_sync(synced + TICKET_MISS_REFRESH_COOLDOWN));
    }

    #[test]
    fn repeated_identical_active_typing_frames_are_throttled_for_four_seconds() {
        let mut cache = AccountTypingCache::default();
        let start = Instant::now();
        assert!(!cache.is_throttled("wxid_a", TypingStatus::Typing, start));
        cache.record_sent("wxid_a", TypingStatus::Typing, start);

        // Identical active status to the same peer within 4s is coalesced.
        let within = start + TYPING_REPEAT_THROTTLE - Duration::from_millis(1);
        assert!(cache.is_throttled("wxid_a", TypingStatus::Typing, within));
        // Different peer, different mode, or explicit stop is never throttled.
        assert!(!cache.is_throttled("wxid_b", TypingStatus::Typing, within));
        assert!(!cache.is_throttled("wxid_a", TypingStatus::Recording, within));
        assert!(!cache.is_throttled("wxid_a", TypingStatus::StopTyping, within));
        // At 4s the refresh is allowed again.
        assert!(!cache.is_throttled(
            "wxid_a",
            TypingStatus::Typing,
            start + TYPING_REPEAT_THROTTLE
        ));

        // Recording a stop clears the throttle immediately so typing can restart.
        cache.record_sent("wxid_a", TypingStatus::StopTyping, within);
        assert!(!cache.is_throttled("wxid_a", TypingStatus::Typing, within));
    }

    #[test]
    fn biz7_notice_refresh_skips_idle_accounts_and_coalesces_bursts() {
        let mut cache = AccountTypingCache::default();
        let start = Instant::now();
        assert!(!cache.should_refresh_on_notice(start));
        cache.apply_page(TypingTicketSyncReply {
            continue_flag: 0,
            synckey: 1,
            reset: false,
            items: Vec::new(),
        });
        assert!(cache.should_refresh_on_notice(start));
        assert!(!cache.should_refresh_on_notice(
            start + TICKET_NOTICE_REFRESH_COOLDOWN - Duration::from_millis(1)
        ));
        assert!(cache.should_refresh_on_notice(start + TICKET_NOTICE_REFRESH_COOLDOWN));
    }

    #[tokio::test]
    async fn set_typing_returns_unsupported_or_disconnected_without_failing() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(&tmp.path().join("data")).unwrap());
        store.create_account("one").unwrap();
        let core = Core::new(store.clone(), None).unwrap();
        let state = crate::runtime::tests::state();
        core.save_state("one", &state).unwrap();

        let group = core
            .set_typing(
                "one",
                "123@chatroom",
                TypingSendRequest {
                    active: true,
                    mode: Some(TypingMode::Typing),
                },
            )
            .await
            .unwrap();
        assert!(!group.delivered);
        assert_eq!(group.status, TypingDeliveryStatus::UnsupportedThread);

        let own = core
            .set_typing(
                "one",
                &state.own_username,
                TypingSendRequest {
                    active: true,
                    mode: Some(TypingMode::Typing),
                },
            )
            .await
            .unwrap();
        assert!(!own.delivered);
        assert_eq!(own.status, TypingDeliveryStatus::UnsupportedThread);

        let offline = core
            .set_typing(
                "one",
                "wxid_peer_001",
                TypingSendRequest {
                    active: true,
                    mode: Some(TypingMode::Typing),
                },
            )
            .await
            .unwrap();
        assert!(!offline.delivered);
        assert_eq!(offline.status, TypingDeliveryStatus::Disconnected);
    }
}
