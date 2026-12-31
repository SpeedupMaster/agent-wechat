//! Per-account outbound pacing, rate-limit circuit breaking, renewal throttling,
//! and timer jitter helpers for native WeChat connections.
//!
//! All pacing sleeps and cooldowns apply only when the account runs against the
//! native WeChat upstream (`UpstreamKind::Native`), leaving simulator and unit
//! tests fast and deterministic.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Category of outbound WeChat operation for pacing and rate-budget enforcement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OutboundClass {
    /// Ordinary message send (text, media, sticker, quote, recall, moments post/comment).
    Message,
    /// One item inside a multi-item batch (separate forward, media batch, multi-chunk voice).
    BatchStep,
    /// High-sensitivity social-graph or group-membership action (friend search/add/accept, group create/invite).
    SocialWrite,
    /// Paginated contact/metadata lookup batch (CGI 182 `BatchGetContact`).
    ContactLookup,
}

const MESSAGE_MIN_MS: u64 = 450;
const MESSAGE_MAX_MS: u64 = 1_100;
const BATCH_STEP_MIN_MS: u64 = 750;
const BATCH_STEP_MAX_MS: u64 = 1_800;
const SOCIAL_WRITE_MIN_MS: u64 = 2_500;
const SOCIAL_WRITE_MAX_MS: u64 = 5_500;
const CONTACT_LOOKUP_MIN_MS: u64 = 500;
const CONTACT_LOOKUP_MAX_MS: u64 = 1_400;

/// Humanized delay range (ms) between `receivewxhb` and `openwxhb` (`timingIdentifier`).
pub(crate) const RED_PACKET_OPEN_MIN_MS: u64 = 900;
pub(crate) const RED_PACKET_OPEN_MAX_MS: u64 = 2_200;

/// Humanized delay range (ms) between transfer `Query` and `Act`.
pub(crate) const TRANSFER_ACT_MIN_MS: u64 = 600;
pub(crate) const TRANSFER_ACT_MAX_MS: u64 = 1_500;

const MAX_MESSAGES_PER_MINUTE: usize = 25;
const MAX_SOCIAL_WRITES_PER_HOUR: usize = 15;
const MIN_AUTO_AUTH_COOLDOWN: Duration = Duration::from_secs(10);
const RATE_LIMIT_COOLDOWN_STEPS_SECS: [u64; 4] = [60, 300, 900, 3_600];

/// Sample a uniform random `u64` from a fresh v4 UUID.
pub(crate) fn random_u64() -> u64 {
    let bytes = uuid::Uuid::new_v4();
    u64::from_le_bytes(bytes.as_bytes()[..8].try_into().expect("uuid bytes"))
}

/// Sample a jittered duration uniformly in `[min_ms, max_ms]`.
pub(crate) fn sample_range_ms(min_ms: u64, max_ms: u64) -> Duration {
    let high = max_ms.max(min_ms);
    let span = high.saturating_sub(min_ms).saturating_add(1);
    Duration::from_millis(min_ms.saturating_add(random_u64() % span))
}

/// Derive a persistent 1..=16-byte valid UTF-8 `cloud_device_id` from an
/// account's `device_id`, falling back to `'l'` + lowercase hex when the raw
/// imported device ID contains non-UTF-8 bytes.
pub(crate) fn stable_cloud_device_id(device_id: &[u8]) -> Option<Vec<u8>> {
    if device_id.is_empty() {
        return None;
    }
    let slice = &device_id[..device_id.len().min(16)];
    if std::str::from_utf8(slice).is_ok() {
        Some(slice.to_vec())
    } else {
        use std::fmt::Write as _;
        let mut encoded = String::with_capacity(1 + device_id.len() * 2);
        encoded.push('l');
        for byte in device_id {
            let _ = write!(&mut encoded, "{byte:02x}");
        }
        encoded.truncate(16);
        Some(encoded.into_bytes())
    }
}

/// Apply bounded `±pct%` jitter to `base`.
pub(crate) fn jitter_duration_pct(base: Duration, pct: u64) -> Duration {
    let base_ms = u64::try_from(base.as_millis()).unwrap_or(u64::MAX);
    let span = base_ms.saturating_mul(pct) / 100;
    if span == 0 {
        return base;
    }
    let offset = random_u64() % (span.saturating_mul(2).saturating_add(1));
    Duration::from_millis(base_ms.saturating_sub(span).saturating_add(offset))
}

#[derive(Default)]
struct AccountPaceState {
    last_message: Option<Instant>,
    last_social: Option<Instant>,
    last_lookup: Option<Instant>,
    recent_messages: VecDeque<Instant>,
    recent_social: VecDeque<Instant>,
    rate_limit_streak: u32,
    rate_limit_until: Option<Instant>,
    last_auto_auth: Option<Instant>,
    login_synced_auth: Option<[u8; 32]>,
}

impl AccountPaceState {
    fn prune(&mut self, now: Instant) {
        let one_minute = Duration::from_secs(60);
        while self
            .recent_messages
            .front()
            .is_some_and(|at| now.saturating_duration_since(*at) >= one_minute)
        {
            self.recent_messages.pop_front();
        }
        let one_hour = Duration::from_secs(3_600);
        while self
            .recent_social
            .front()
            .is_some_and(|at| now.saturating_duration_since(*at) >= one_hour)
        {
            self.recent_social.pop_front();
        }
    }
}

/// Process-wide per-account pacing, cooldown circuit breaker, and login-sync tracker.
#[derive(Default)]
pub(crate) struct OutboundGovernor {
    accounts: Mutex<BTreeMap<String, AccountPaceState>>,
}

impl OutboundGovernor {
    /// Compute how long to wait before executing an outbound operation of `class`.
    /// Returns `Err(remaining)` if the account is currently in a rate-limit cooldown
    /// or has exhausted its hourly social-graph budget.
    pub(crate) fn plan_wait(
        &self,
        account: &str,
        class: OutboundClass,
        now: Instant,
    ) -> std::result::Result<Duration, Duration> {
        let Ok(mut map) = self.accounts.lock() else {
            return Ok(Duration::ZERO);
        };
        let state = map.entry(account.to_owned()).or_default();
        state.prune(now);
        if let Some(until) = state.rate_limit_until {
            if now < until {
                return Err(until.saturating_duration_since(now));
            }
            state.rate_limit_until = None;
        }
        let (last, target) = match class {
            OutboundClass::Message => {
                if state.recent_messages.len() >= MAX_MESSAGES_PER_MINUTE {
                    let oldest = state.recent_messages.front().copied().unwrap_or(now);
                    let wait = Duration::from_secs(60)
                        .saturating_sub(now.saturating_duration_since(oldest));
                    return Ok(wait.max(sample_range_ms(MESSAGE_MIN_MS, MESSAGE_MAX_MS)));
                }
                (
                    state.last_message,
                    sample_range_ms(MESSAGE_MIN_MS, MESSAGE_MAX_MS),
                )
            }
            OutboundClass::BatchStep => (
                state.last_message,
                sample_range_ms(BATCH_STEP_MIN_MS, BATCH_STEP_MAX_MS),
            ),
            OutboundClass::SocialWrite => {
                if state.recent_social.len() >= MAX_SOCIAL_WRITES_PER_HOUR {
                    let oldest = state.recent_social.front().copied().unwrap_or(now);
                    let remaining = Duration::from_secs(3_600)
                        .saturating_sub(now.saturating_duration_since(oldest));
                    return Err(remaining.max(Duration::from_secs(60)));
                }
                (
                    state.last_social,
                    sample_range_ms(SOCIAL_WRITE_MIN_MS, SOCIAL_WRITE_MAX_MS),
                )
            }
            OutboundClass::ContactLookup => (
                state.last_lookup,
                sample_range_ms(CONTACT_LOOKUP_MIN_MS, CONTACT_LOOKUP_MAX_MS),
            ),
        };
        let wait = last
            .map(|at| target.saturating_sub(now.saturating_duration_since(at)))
            .unwrap_or(Duration::ZERO);
        Ok(wait)
    }

    /// Record completion of an outbound action of `class`.
    pub(crate) fn note_action(&self, account: &str, class: OutboundClass, now: Instant) {
        let Ok(mut map) = self.accounts.lock() else {
            return;
        };
        let state = map.entry(account.to_owned()).or_default();
        state.prune(now);
        match class {
            OutboundClass::Message | OutboundClass::BatchStep => {
                state.last_message = Some(now);
                state.recent_messages.push_back(now);
            }
            OutboundClass::SocialWrite => {
                state.last_social = Some(now);
                state.recent_social.push_back(now);
            }
            OutboundClass::ContactLookup => {
                state.last_lookup = Some(now);
            }
        }
    }

    /// Trip or escalate the rate-limit circuit breaker for `account` after WeChat
    /// returned a frequency-limit or anti-spam code (`-34`, `-24`, `-44`, `-205`).
    pub(crate) fn record_rate_limit(&self, account: &str, now: Instant) -> Duration {
        let Ok(mut map) = self.accounts.lock() else {
            return Duration::from_secs(RATE_LIMIT_COOLDOWN_STEPS_SECS[0]);
        };
        let state = map.entry(account.to_owned()).or_default();
        let idx = (state.rate_limit_streak as usize).min(RATE_LIMIT_COOLDOWN_STEPS_SECS.len() - 1);
        state.rate_limit_streak = state.rate_limit_streak.saturating_add(1);
        let base = Duration::from_secs(RATE_LIMIT_COOLDOWN_STEPS_SECS[idx]);
        let cooldown = jitter_duration_pct(base, 15);
        state.rate_limit_until = Some(now + cooldown);
        cooldown
    }

    /// Reset the consecutive rate-limit streak after a clean accepted outbound call.
    pub(crate) fn record_success(&self, account: &str) {
        if let Ok(mut map) = self.accounts.lock() {
            if let Some(state) = map.get_mut(account) {
                state.rate_limit_streak = 0;
            }
        }
    }

    /// Check whether an `AutoAuth` attempt is allowed now (enforcing minimum cooldown).
    pub(crate) fn try_claim_auto_auth(&self, account: &str, now: Instant) -> bool {
        let Ok(mut map) = self.accounts.lock() else {
            return true;
        };
        let state = map.entry(account.to_owned()).or_default();
        if state
            .last_auto_auth
            .is_some_and(|at| now.saturating_duration_since(at) < MIN_AUTO_AUTH_COOLDOWN)
        {
            return false;
        }
        state.last_auto_auth = Some(now);
        true
    }

    /// Returns `true` if `auth` has already completed its post-login full sync
    /// (so a transient long-link reconnect need not replay `Login`-scene storms).
    pub(crate) fn login_sync_completed(&self, account: &str, auth: &[u8; 32]) -> bool {
        self.accounts
            .lock()
            .ok()
            .and_then(|map| map.get(account).and_then(|s| s.login_synced_auth))
            .is_some_and(|recorded| recorded == *auth)
    }

    /// Mark `auth` as having completed its initial post-login sync drains.
    pub(crate) fn mark_login_sync_completed(&self, account: &str, auth: [u8; 32]) {
        if let Ok(mut map) = self.accounts.lock() {
            map.entry(account.to_owned()).or_default().login_synced_auth = Some(auth);
        }
    }

    /// Record a rejected outbound send service code and trip cooldown when it
    /// indicates a WeChat rate limit or anti-spam throttle.
    pub(crate) fn record_send_service_code(&self, account: &str, code: Option<i32>) {
        if code.is_some_and(|c| {
            matches!(
                c,
                wechat_protocol::ServiceRejected::RATE_LIMITED
                    | wechat_protocol::ServiceRejected::SEND_RATE_LIMITED
                    | wechat_protocol::ServiceRejected::VERIFICATION_REQUIRED
                    | wechat_protocol::ServiceRejected::SPAM_REJECTED
            )
        }) {
            self.record_rate_limit(account, Instant::now());
        }
    }

    /// Jitter a timer duration by `±20%` only on native upstreams.
    pub(crate) fn native_jitter(&self, native: bool, base: Duration) -> Duration {
        if native {
            jitter_duration_pct(base, 20)
        } else {
            base
        }
    }

    /// Clear all ephemeral pacing and cooldown state for `account` on sign-out/reset.
    pub(crate) fn clear_account(&self, account: &str) {
        if let Ok(mut map) = self.accounts.lock() {
            map.remove(account);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_limit_circuit_breaker_escalates_and_clears_on_reset() {
        let gov = OutboundGovernor::default();
        let t0 = Instant::now();
        let first = gov.record_rate_limit("a", t0);
        assert!(first >= Duration::from_secs(50) && first <= Duration::from_secs(70));
        assert!(gov.plan_wait("a", OutboundClass::Message, t0).is_err());

        let second = gov.record_rate_limit("a", t0);
        assert!(second >= Duration::from_secs(250) && second <= Duration::from_secs(350));

        gov.clear_account("a");
        assert!(gov.plan_wait("a", OutboundClass::Message, t0).is_ok());
    }

    #[test]
    fn auto_auth_cooldown_blocks_immediate_repeat() {
        let gov = OutboundGovernor::default();
        let t0 = Instant::now();
        assert!(gov.try_claim_auto_auth("a", t0));
        assert!(!gov.try_claim_auto_auth("a", t0 + Duration::from_secs(2)));
        assert!(gov.try_claim_auto_auth("a", t0 + Duration::from_secs(11)));
    }

    #[test]
    fn login_sync_marker_tracks_authorization_digest() {
        let gov = OutboundGovernor::default();
        let auth_a = [1u8; 32];
        let auth_b = [2u8; 32];
        assert!(!gov.login_sync_completed("a", &auth_a));
        gov.mark_login_sync_completed("a", auth_a);
        assert!(gov.login_sync_completed("a", &auth_a));
        assert!(!gov.login_sync_completed("a", &auth_b));
    }
}
