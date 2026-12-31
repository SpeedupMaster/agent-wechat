//! MMTLS short-link early-data exchange helpers for standard and opt-in raw RPCs.

use super::*;

/// Asynchronous MMTLS short-link exchange using a pluggable [`HttpTransport`]
/// and [`Clock`].
pub async fn short_exchange_async(
    session: &ShortSession,
    host: &str,
    path: &str,
    payload: &[u8],
    timeout: Duration,
    http: &dyn HttpTransport,
    clock: &dyn Clock,
) -> Result<Vec<u8>> {
    short_exchange_inner(session, host, path, payload, timeout, http, clock, false).await
}

/// Asynchronous MMTLS short-link exchange for opt-in raw authenticated RPCs,
/// validating `path` with [`crate::raw_rpc::validate_raw_rpc_path`] instead of
/// the standard route allowlist.
pub(crate) async fn short_exchange_raw_async(
    session: &ShortSession,
    host: &str,
    path: &str,
    payload: &[u8],
    timeout: Duration,
    http: &dyn HttpTransport,
    clock: &dyn Clock,
) -> Result<Vec<u8>> {
    short_exchange_inner(session, host, path, payload, timeout, http, clock, true).await
}

#[allow(clippy::too_many_arguments)]
async fn short_exchange_inner(
    session: &ShortSession,
    host: &str,
    path: &str,
    payload: &[u8],
    timeout: Duration,
    http: &dyn HttpTransport,
    clock: &dyn Clock,
    allow_raw_path: bool,
) -> Result<Vec<u8>> {
    let (hello, extensions, wire) = prepare_short_exchange_at_inner(
        session,
        host,
        path,
        payload,
        clock.unix_time_secs()?,
        allow_raw_path,
    )?;
    let url = url::Url::parse(&format!(
        "http://{host}/mmtls/{}",
        hex::encode(random::<4>()?)
    ))?;
    let response = http
        .send(HttpRequest {
            method: HttpMethod::Post,
            url,
            headers: vec![
                ("Content-Type".into(), "application/octet-stream".into()),
                ("User-Agent".into(), "MicroMessenger Client".into()),
                ("Upgrade".into(), "mmtls".into()),
                ("Accept".into(), "*/*".into()),
                ("Cache-Control".into(), "no-cache".into()),
                ("Connection".into(), "close".into()),
            ],
            body: wire,
            timeout,
            max_response_bytes: crate::MAX_MESSAGE_BYTES,
        })
        .await?;
    ensure!(
        response.status == 200,
        "Native shortlink HTTP status {}",
        response.status
    );
    ensure!(
        response.body.len() <= crate::MAX_MESSAGE_BYTES,
        "Shortlink receive budget exceeded"
    );
    decode_short_reply(&response.body, session, &hello, &extensions)
}

#[cfg(test)]
pub(super) fn prepare_short_exchange_at(
    session: &ShortSession,
    host: &str,
    path: &str,
    payload: &[u8],
    now_secs: u32,
) -> Result<(Vec<u8>, Vec<u8>, Vec<u8>)> {
    prepare_short_exchange_at_inner(session, host, path, payload, now_secs, false)
}

fn prepare_short_exchange_at_inner(
    session: &ShortSession,
    host: &str,
    path: &str,
    payload: &[u8],
    now_secs: u32,
    allow_raw_path: bool,
) -> Result<(Vec<u8>, Vec<u8>, Vec<u8>)> {
    validate_host(host)?;
    if allow_raw_path {
        crate::raw_rpc::validate_raw_rpc_path(path)?;
    } else {
        validate_short_route(path)?;
    }
    ensure!(
        payload.len() <= crate::MAX_MESSAGE_BYTES,
        "Payload too large"
    );
    let (hello, extensions) = early_hello_at(&session.ticket, now_secs)?;
    let keys = expand(
        &session.access_psk,
        &[b"early data key expansion".as_slice(), &sha256(&hello)].concat(),
        28,
    )?;
    let route = section(
        &[
            sized(path.as_bytes())?,
            sized(host.as_bytes())?,
            section(payload),
        ]
        .concat(),
    );
    let mut wire = [
        frame(0x19, &hello)?,
        seal(0x19, &extensions, &keys[..16], &keys[16..], 1)?,
    ]
    .concat();
    // The route is one application message, but large encrypted upload chunks
    // span records. Every data record and the close use consecutive nonces.
    let mut sequence = 2;
    for chunk in route.chunks(MAX_RECORD_PLAINTEXT) {
        wire.extend(seal(0x17, chunk, &keys[..16], &keys[16..], sequence)?);
        sequence += 1;
    }
    wire.extend(seal(
        0x15,
        &section(&[0, 1, 1]),
        &keys[..16],
        &keys[16..],
        sequence,
    )?);
    Ok((hello, extensions, wire))
}

struct CachedShortLink {
    host: String,
    access_psk: Vec<u8>,
    tickets: ZeroizingTickets,
    next_ticket: usize,
    certificate_region: Option<u32>,
    issued_ms: u64,
    /// Wall-clock issue time, when the issuer had one.
    issued_unix_ms: Option<u64>,
}

impl Drop for CachedShortLink {
    fn drop(&mut self) {
        self.access_psk.zeroize();
    }
}

impl CachedShortLink {
    fn ticket_reusable(&self, ticket: &Ticket, now_ms: u64) -> bool {
        let lifetime_ms = u64::from(ticket.lifetime)
            .saturating_mul(1000)
            .saturating_sub(SHORT_LINK_EXPIRY_MARGIN.as_millis() as u64)
            .min(SHORT_LINK_MAX_REUSE.as_millis() as u64);
        now_ms.saturating_sub(self.issued_ms) < lifetime_ms
    }

    fn next_reusable(&mut self, host: &str, now_ms: u64) -> Option<ShortSession> {
        if self.host != host || self.tickets.0.is_empty() {
            return None;
        }
        let len = self.tickets.0.len();
        let start = self.next_ticket % len;
        for offset in 0..len {
            let index = (start + offset) % len;
            let ticket = &self.tickets.0[index];
            if self.ticket_reusable(ticket, now_ms) {
                self.next_ticket = (index + 1) % len;
                return Some(ShortSession {
                    access_psk: self.access_psk.clone(),
                    ticket: ticket.clone(),
                });
            }
        }
        None
    }

    /// Whether the ticket is younger than `max_age` on both clocks. A
    /// monotonic clock may pause while the host sleeps, and a wall clock may be
    /// set; a ticket from the future, or of unknown wall age, is not younger.
    fn younger_than(&self, max_age: Duration, now_ms: u64, now_unix_ms: u64) -> bool {
        let max_age_ms = max_age.as_millis() as u64;
        let younger =
            |now: u64, issued: u64| now.checked_sub(issued).is_some_and(|age| age < max_age_ms);
        younger(now_ms, self.issued_ms)
            && self
                .issued_unix_ms
                .is_some_and(|issued| younger(now_unix_ms, issued))
    }
}

/// The short-link resumption tickets an account's owner or prelogin flow reuses
/// between requests. The long-link handshake issues an access PSK and `1..=4`
/// tickets with lifetimes; short-link requests rotate through them, so a new
/// long-link handshake is only needed when no ticket is cached for the host,
/// the cached tickets are near expiry or too old for the request, or a short
/// exchange that used one failed. Held only in memory and zeroized when replaced.
#[derive(Default)]
pub(crate) struct ShortLinkCache {
    entry: std::sync::Mutex<Option<CachedShortLink>>,
}

impl ShortLinkCache {
    /// A clone of the next reusable cached ticket for `host`.
    pub(crate) fn get_at_ms(&self, host: &str, now_ms: u64) -> Option<ShortSession> {
        let mut entry = self.entry.lock().ok()?;
        entry.as_mut()?.next_reusable(host, now_ms)
    }

    /// The next reusable cached ticket and certificate region for `host`.
    pub(crate) fn get_with_region(
        &self,
        host: &str,
        clock: &dyn Clock,
    ) -> Option<(ShortSession, u32)> {
        let now_ms = clock.monotonic_ms();
        let mut entry = self.entry.lock().ok()?;
        let cached = entry.as_mut()?;
        let region = cached.certificate_region?;
        cached
            .next_reusable(host, now_ms)
            .map(|session| (session, region))
    }

    /// The next reusable cached ticket for `host` while fresh enough for a call.
    pub(crate) fn get_for_call(&self, host: &str, clock: &dyn Clock) -> Option<ShortSession> {
        let now_ms = clock.monotonic_ms();
        let now_unix_ms = clock.unix_time_ms().ok()?;
        let mut entry = self.entry.lock().ok()?;
        let cached = entry.as_mut()?;
        if !cached.younger_than(CALL_SHORT_LINK_MAX_REUSE, now_ms, now_unix_ms) {
            return None;
        }
        cached.next_reusable(host, now_ms)
    }

    /// Remember all tickets and region from a long-link handshake to `host`.
    pub(crate) fn put_session(&self, host: &str, session: &AsyncSession, clock: &dyn Clock) {
        let tickets = if session.core.tickets.0.is_empty() {
            vec![session.short.ticket.clone()]
        } else {
            session.core.tickets.0.clone()
        };
        self.put_entry(
            host,
            session.short.access_psk.clone(),
            tickets,
            Some(session.certificate_region),
            clock.monotonic_ms(),
            clock.unix_time_ms().ok(),
        );
    }

    /// Remember the ticket a long-link handshake to `host` just issued.
    #[cfg(test)]
    pub(crate) fn put_issued(&self, host: &str, session: ShortSession, clock: &dyn Clock) {
        self.put_entry(
            host,
            session.access_psk.clone(),
            vec![session.ticket.clone()],
            None,
            clock.monotonic_ms(),
            clock.unix_time_ms().ok(),
        );
    }

    #[cfg(test)]
    pub(crate) fn put_tickets_for_test(
        &self,
        host: &str,
        access_psk: Vec<u8>,
        tickets: Vec<Ticket>,
        certificate_region: Option<u32>,
        clock: &dyn Clock,
    ) {
        self.put_entry(
            host,
            access_psk,
            tickets,
            certificate_region,
            clock.monotonic_ms(),
            clock.unix_time_ms().ok(),
        );
    }

    /// Remember a ticket whose wall-clock issue time is unknown.
    #[cfg(test)]
    pub(crate) fn put_at_ms(&self, host: &str, session: ShortSession, issued_ms: u64) {
        self.put_entry(
            host,
            session.access_psk.clone(),
            vec![session.ticket.clone()],
            None,
            issued_ms,
            None,
        );
    }

    fn put_entry(
        &self,
        host: &str,
        access_psk: Vec<u8>,
        tickets: Vec<Ticket>,
        certificate_region: Option<u32>,
        issued_ms: u64,
        issued_unix_ms: Option<u64>,
    ) {
        if let Ok(mut entry) = self.entry.lock() {
            *entry = Some(CachedShortLink {
                host: host.to_string(),
                access_psk,
                tickets: ZeroizingTickets(tickets),
                next_ticket: 0,
                certificate_region,
                issued_ms,
                issued_unix_ms,
            });
        }
    }

    /// Forget the cached ticket so the next request performs a handshake.
    pub(crate) fn invalidate(&self) {
        if let Ok(mut entry) = self.entry.lock() {
            *entry = None;
        }
    }

    /// Forget the cached ticket unless `error` is a transient transport failure
    /// (timeout, disconnect, interruption) where the cached PSK tickets remain valid.
    pub(crate) fn invalidate_on_error(&self, error: &anyhow::Error) {
        if is_transient_short_link_error(error) {
            return;
        }
        self.invalidate();
    }

    /// Forget the cached ticket only when it belongs to `host`.
    pub(crate) fn invalidate_host(&self, host: &str) {
        if let Ok(mut entry) = self.entry.lock() {
            if entry.as_ref().is_some_and(|cached| cached.host == host) {
                *entry = None;
            }
        }
    }

    /// Forget the cached ticket for `host` unless `error` is a transient
    /// transport failure where the cached PSK tickets remain valid.
    pub(crate) fn invalidate_host_on_error(&self, host: &str, error: &anyhow::Error) {
        if is_transient_short_link_error(error) {
            return;
        }
        self.invalidate_host(host);
    }
}

fn is_transient_short_link_error(error: &anyhow::Error) -> bool {
    matches!(
        crate::transport::find_transport_error(error),
        Some(
            crate::transport::TransportError::Timeout
                | crate::transport::TransportError::Disconnected
                | crate::transport::TransportError::Interrupted
        )
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FixedClock(u64, u64);
    impl Clock for FixedClock {
        fn monotonic_ms(&self) -> u64 {
            self.0
        }
        fn unix_time_ms(&self) -> Result<u64> {
            Ok(self.1)
        }
    }

    fn ticket(tag: u8, lifetime: u32) -> Ticket {
        Ticket {
            kind: 1,
            lifetime,
            reserved: 0,
            nonce: vec![tag; 12],
            opaque: vec![tag; 16],
        }
    }

    #[test]
    fn short_link_cache_rotates_all_issued_tickets_and_skips_expired() {
        let cache = ShortLinkCache::default();
        let clock = FixedClock(1_000, 1_700_000_000_000);
        cache.put_tickets_for_test(
            "long.weixin.qq.com",
            vec![0x42; 32],
            vec![
                ticket(1, 300),
                ticket(2, 3600),
                ticket(3, 3600),
                ticket(4, 3600),
            ],
            Some(2),
            &clock,
        );
        let tags: Vec<u8> = (0..6)
            .map(|_| {
                let (session, region) =
                    cache.get_with_region("long.weixin.qq.com", &clock).unwrap();
                assert_eq!(region, 2);
                session.ticket.opaque[0]
            })
            .collect();
        assert_eq!(tags, vec![1, 2, 3, 4, 1, 2]);

        // After 250s, ticket 1 (300s lifetime minus 60s margin = 240s) is expired,
        // while tickets 2..=4 remain reusable in rotation order.
        let later = FixedClock(251_000, 1_700_000_250_000);
        let tags_later: Vec<u8> = (0..4)
            .map(|_| {
                cache
                    .get_at_ms("long.weixin.qq.com", later.monotonic_ms())
                    .unwrap()
                    .ticket
                    .opaque[0]
            })
            .collect();
        assert_eq!(tags_later, vec![3, 4, 2, 3]);

        // `invalidate_host` ignores non-matching hosts and clears matching hosts.
        cache.invalidate_host("other.weixin.qq.com");
        assert!(cache
            .get_at_ms("long.weixin.qq.com", later.monotonic_ms())
            .is_some());
        cache.invalidate_host("long.weixin.qq.com");
        assert!(cache
            .get_at_ms("long.weixin.qq.com", later.monotonic_ms())
            .is_none());
    }
}
