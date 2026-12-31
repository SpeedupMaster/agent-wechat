//! Per-account outbound pacing, per-class rate-limit circuit breaking, renewal
//! throttling, and timer jitter helpers for native WeChat connections.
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum CooldownBucket {
    Messaging,
    SocialWrite,
    ContactLookup,
}

impl OutboundClass {
    fn bucket(self) -> CooldownBucket {
        match self {
            Self::Message | Self::BatchStep => CooldownBucket::Messaging,
            Self::SocialWrite => CooldownBucket::SocialWrite,
            Self::ContactLookup => CooldownBucket::ContactLookup,
        }
    }
}

const MESSAGE_MEDIAN_MS: u64 = 480;
const MESSAGE_SIGMA: f64 = 0.90;
const MESSAGE_CAP_MS: u64 = 3_000;

const SOCIAL_WRITE_MEDIAN_MS: u64 = 3_000;
const SOCIAL_WRITE_SIGMA: f64 = 0.80;
const SOCIAL_WRITE_CAP_MS: u64 = 12_000;

const CONTACT_LOOKUP_MEDIAN_MS: u64 = 550;
const CONTACT_LOOKUP_SIGMA: f64 = 0.85;
const CONTACT_LOOKUP_CAP_MS: u64 = 3_500;

const RED_PACKET_OPEN_MEDIAN_MS: u64 = 1_050;
const RED_PACKET_OPEN_SIGMA: f64 = 0.60;
const RED_PACKET_OPEN_CAP_MS: u64 = 4_000;

const TRANSFER_ACT_MEDIAN_MS: u64 = 800;
const TRANSFER_ACT_SIGMA: f64 = 0.60;
const TRANSFER_ACT_CAP_MS: u64 = 3_000;

const MAX_MESSAGES_PER_MINUTE: usize = 25;
const MAX_SOCIAL_WRITES_PER_HOUR: usize = 15;
const MIN_AUTO_AUTH_COOLDOWN: Duration = Duration::from_secs(10);
const RATE_LIMIT_COOLDOWN_STEPS_SECS: [u64; 4] = [60, 300, 900, 3_600];

fn mix64(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// Sample two independent mixed 64-bit words from a fresh v4 UUID.
fn random_pair_u64() -> (u64, u64) {
    let bytes = uuid::Uuid::new_v4();
    let raw = bytes.as_bytes();
    let a = u64::from_le_bytes(raw[..8].try_into().expect("uuid low"));
    let b = u64::from_le_bytes(raw[8..].try_into().expect("uuid high"));
    (mix64(a ^ b.rotate_left(17)), mix64(b ^ a.rotate_right(23)))
}

/// Sample a uniform random `u64` from a fresh v4 UUID.
pub(crate) fn random_u64() -> u64 {
    random_pair_u64().0
}

/// Convert two 64-bit words into a floorless log-normal duration (`median_ms * exp(sigma * Z)`),
/// clamped only at `[0, cap_ms]`.
pub(crate) fn lognormal_ms_from_bits(
    r1: u64,
    r2: u64,
    median_ms: u64,
    sigma: f64,
    cap_ms: u64,
) -> Duration {
    if median_ms == 0 || cap_ms == 0 {
        return Duration::ZERO;
    }
    const SCALE_53: f64 = (1u64 << 53) as f64;
    let u1 = (((r1 >> 11) as f64) + 0.5) / SCALE_53;
    let u2 = (((r2 >> 11) as f64) + 0.5) / SCALE_53;
    let z = (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos();
    let raw_ms = (median_ms as f64) * (sigma * z).exp();
    let bounded = raw_ms.max(0.0).min(cap_ms as f64).round() as u64;
    Duration::from_millis(bounded)
}

/// Sample a floorless log-normal inter-arrival gap with median `median_ms` and upper bound `cap_ms`.
pub(crate) fn sample_lognormal_ms(median_ms: u64, sigma: f64, cap_ms: u64) -> Duration {
    let (r1, r2) = random_pair_u64();
    lognormal_ms_from_bits(r1, r2, median_ms, sigma, cap_ms)
}

/// Sample a natural UI pause between inspecting a red-packet cover and opening it.
pub(crate) fn sample_red_packet_open_delay() -> Duration {
    sample_lognormal_ms(
        RED_PACKET_OPEN_MEDIAN_MS,
        RED_PACKET_OPEN_SIGMA,
        RED_PACKET_OPEN_CAP_MS,
    )
}

/// Sample a natural UI pause between querying a pending transfer and acting on it.
pub(crate) fn sample_transfer_act_delay() -> Duration {
    sample_lognormal_ms(
        TRANSFER_ACT_MEDIAN_MS,
        TRANSFER_ACT_SIGMA,
        TRANSFER_ACT_CAP_MS,
    )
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
struct ClassCooldown {
    streak: u32,
    until: Option<Instant>,
}

#[derive(Default)]
struct AccountPaceState {
    last_message: Option<Instant>,
    last_social: Option<Instant>,
    last_lookup: Option<Instant>,
    recent_messages: VecDeque<Instant>,
    recent_social: VecDeque<Instant>,
    cooldowns: BTreeMap<CooldownBucket, ClassCooldown>,
    last_auto_auth: Option<Instant>,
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

/// Process-wide per-account pacing and per-class cooldown circuit breaker.
#[derive(Default)]
pub(crate) struct OutboundGovernor {
    accounts: Mutex<BTreeMap<String, AccountPaceState>>,
}

impl OutboundGovernor {
    /// Compute how long to wait before executing an outbound operation of `class`.
    /// Returns `Err(remaining)` if `class`'s bucket is currently in a rate-limit
    /// cooldown or has exhausted its hourly social-graph budget.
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
        if let Some(cd) = state.cooldowns.get_mut(&class.bucket()) {
            if let Some(until) = cd.until {
                if now < until {
                    return Err(until.saturating_duration_since(now));
                }
                cd.until = None;
            }
        }
        let (last, target) = match class {
            OutboundClass::Message | OutboundClass::BatchStep => {
                let gap = sample_lognormal_ms(MESSAGE_MEDIAN_MS, MESSAGE_SIGMA, MESSAGE_CAP_MS);
                if state.recent_messages.len() >= MAX_MESSAGES_PER_MINUTE {
                    let oldest = state.recent_messages.front().copied().unwrap_or(now);
                    let wait = Duration::from_secs(60)
                        .saturating_sub(now.saturating_duration_since(oldest));
                    return Ok(wait.max(gap));
                }
                (state.last_message, gap)
            }
            OutboundClass::SocialWrite => {
                if state.recent_social.len() >= MAX_SOCIAL_WRITES_PER_HOUR {
                    let oldest = state.recent_social.front().copied().unwrap_or(now);
                    let remaining = Duration::from_secs(3_600)
                        .saturating_sub(now.saturating_duration_since(oldest));
                    return Err(remaining.max(Duration::from_secs(60)));
                }
                (
                    state.last_social,
                    sample_lognormal_ms(
                        SOCIAL_WRITE_MEDIAN_MS,
                        SOCIAL_WRITE_SIGMA,
                        SOCIAL_WRITE_CAP_MS,
                    ),
                )
            }
            OutboundClass::ContactLookup => (
                state.last_lookup,
                sample_lognormal_ms(
                    CONTACT_LOOKUP_MEDIAN_MS,
                    CONTACT_LOOKUP_SIGMA,
                    CONTACT_LOOKUP_CAP_MS,
                ),
            ),
        };
        let wait = last
            .map(|at| target.saturating_sub(now.saturating_duration_since(at)))
            .unwrap_or(Duration::ZERO);
        Ok(wait)
    }

    /// Record completion timestamp of an outbound action of `class`.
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

    /// Trip or escalate the rate-limit circuit breaker for `class`'s bucket on `account`
    /// after WeChat returned a frequency-limit or anti-spam code (`-34`, `-24`, `-44`, `-205`).
    pub(crate) fn record_rate_limit(
        &self,
        account: &str,
        class: OutboundClass,
        now: Instant,
    ) -> Duration {
        let Ok(mut map) = self.accounts.lock() else {
            return Duration::from_secs(RATE_LIMIT_COOLDOWN_STEPS_SECS[0]);
        };
        let state = map.entry(account.to_owned()).or_default();
        let entry = state.cooldowns.entry(class.bucket()).or_default();
        let idx = (entry.streak as usize).min(RATE_LIMIT_COOLDOWN_STEPS_SECS.len() - 1);
        entry.streak = entry.streak.saturating_add(1);
        let base_ms = RATE_LIMIT_COOLDOWN_STEPS_SECS[idx].saturating_mul(1_000);
        let cooldown = sample_lognormal_ms(base_ms, 0.30, base_ms.saturating_mul(3))
            .max(Duration::from_millis(base_ms / 2));
        entry.until = Some(now + cooldown);
        cooldown
    }

    /// Reset the consecutive rate-limit streak for `class`'s bucket after a clean accepted call.
    pub(crate) fn record_class_success(&self, account: &str, class: OutboundClass) {
        if let Ok(mut map) = self.accounts.lock() {
            if let Some(state) = map.get_mut(account) {
                if let Some(entry) = state.cooldowns.get_mut(&class.bucket()) {
                    entry.streak = 0;
                }
            }
        }
    }

    /// Reset the consecutive message-send rate-limit streak after a clean accepted send.
    pub(crate) fn record_success(&self, account: &str) {
        self.record_class_success(account, OutboundClass::Message);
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

    /// Record a rejected outbound send service code and trip message cooldown when it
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
            self.record_rate_limit(account, OutboundClass::Message, Instant::now());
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

impl crate::Core {
    pub(crate) async fn sleep_login_poll_secs(&self, secs: u64) {
        let native = self.upstream.kind() == crate::upstream::UpstreamKind::Native;
        let delay = self
            .outbound_governor
            .native_jitter(native, Duration::from_secs(secs));
        tokio::time::sleep(delay).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lognormal_sampler_has_no_artificial_floor_and_respects_cap() {
        // Near-zero u1 with cos(pi) = -1 yields deep negative Z -> sub-50ms burst gap (no 450ms floor).
        let fast = lognormal_ms_from_bits(
            0,
            1u64 << 63,
            MESSAGE_MEDIAN_MS,
            MESSAGE_SIGMA,
            MESSAGE_CAP_MS,
        );
        assert!(fast < Duration::from_millis(50));

        // Near-zero u1 with cos(0) = +1 yields large positive Z -> clamped at cap_ms.
        let capped = lognormal_ms_from_bits(0, 0, MESSAGE_MEDIAN_MS, MESSAGE_SIGMA, MESSAGE_CAP_MS);
        assert_eq!(capped, Duration::from_millis(MESSAGE_CAP_MS));

        for _ in 0..64 {
            let draw = sample_lognormal_ms(MESSAGE_MEDIAN_MS, MESSAGE_SIGMA, MESSAGE_CAP_MS);
            assert!(draw <= Duration::from_millis(MESSAGE_CAP_MS));
        }
    }

    #[test]
    fn rate_limit_circuit_breaker_is_scoped_per_operation_bucket_and_escalates() {
        let gov = OutboundGovernor::default();
        let t0 = Instant::now();
        let first = gov.record_rate_limit("a", OutboundClass::SocialWrite, t0);
        assert!(first >= Duration::from_secs(30) && first <= Duration::from_secs(180));
        // SocialWrite is cooled down, while unrelated Message and ContactLookup classes stay open.
        assert!(gov.plan_wait("a", OutboundClass::SocialWrite, t0).is_err());
        assert!(gov.plan_wait("a", OutboundClass::Message, t0).is_ok());
        assert!(gov.plan_wait("a", OutboundClass::ContactLookup, t0).is_ok());

        // Messaging cooldown covers both Message and BatchStep without blocking ContactLookup.
        let msg_first = gov.record_rate_limit("a", OutboundClass::Message, t0);
        assert!(msg_first >= Duration::from_secs(30) && msg_first <= Duration::from_secs(180));
        assert!(gov.plan_wait("a", OutboundClass::Message, t0).is_err());
        assert!(gov.plan_wait("a", OutboundClass::BatchStep, t0).is_err());
        assert!(gov.plan_wait("a", OutboundClass::ContactLookup, t0).is_ok());

        let second = gov.record_rate_limit("a", OutboundClass::SocialWrite, t0);
        assert!(second >= Duration::from_secs(150) && second <= Duration::from_secs(900));

        gov.clear_account("a");
        assert!(gov.plan_wait("a", OutboundClass::SocialWrite, t0).is_ok());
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
}
