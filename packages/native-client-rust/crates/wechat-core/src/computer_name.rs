//! Daemon-wide WeChat device name (`computerName`) configuration and validation.

use crate::Core;
use anyhow::Result;
use sha2::{Digest, Sha256};
use std::path::Path;
use wechat_error::codes;

impl Core {
    /// Derive a deterministic per-install workstation hostname (`pc-<7hex>-linux`)
    /// from an installation or device seed so containerised deployments never
    /// share a constant fallback name.
    pub fn derived_computer_name(seed: &[u8]) -> String {
        let material = if seed.is_empty() {
            b"agent-wechat-default".as_slice()
        } else {
            seed
        };
        let digest = Sha256::digest(material);
        format!(
            "pc-{:02x}{:02x}{:02x}{:01x}-linux",
            digest[0],
            digest[1],
            digest[2],
            digest[3] >> 4
        )
    }

    /// Resolve the default daemon computer name from the host OS hostname
    /// (`HOSTNAME`, `COMPUTERNAME`, or `/etc/hostname` on Unix), rejecting
    /// container IDs and placeholder names (`localhost`, `Linux`, `agent-wechat*`)
    /// and falling back to a deterministic `pc-<id>-linux` name.
    pub fn default_computer_name() -> String {
        let hostname = std::env::var("HOSTNAME").ok();
        let computername = std::env::var("COMPUTERNAME").ok();
        let etc_hostname = read_etc_hostname();
        let machine_id = read_machine_id();
        resolve_default_computer_name(
            hostname.as_deref(),
            computername.as_deref(),
            etc_hostname.as_deref(),
            machine_id.as_deref(),
        )
    }

    /// Resolve the default daemon computer name for `data_dir`: prefers a valid
    /// non-placeholder host OS hostname, then a `pc-<id>-linux` name derived from
    /// the data directory's persisted `server_id` when `registry.sqlite` exists,
    /// without creating or modifying files in `data_dir`.
    pub fn default_computer_name_for_data_dir(data_dir: &Path) -> String {
        let hostname = std::env::var("HOSTNAME").ok();
        let computername = std::env::var("COMPUTERNAME").ok();
        let etc_hostname = read_etc_hostname();
        if let Some(os_name) = resolve_os_computer_name(
            hostname.as_deref(),
            computername.as_deref(),
            etc_hostname.as_deref(),
        ) {
            return os_name;
        }
        if let Some(server_id) = wechat_store::Store::peek_server_id(data_dir) {
            return Self::derived_computer_name(server_id.as_bytes());
        }
        let machine_id = read_machine_id();
        resolve_default_computer_name(
            hostname.as_deref(),
            computername.as_deref(),
            etc_hostname.as_deref(),
            machine_id.as_deref(),
        )
    }

    /// Check and normalize a daemon computer name without a core: trimmed,
    /// non-empty, at most 100 UTF-8 bytes and free of control characters.
    pub fn check_computer_name(name: &str) -> Result<String> {
        let trimmed = name.trim();
        anyhow::ensure!(
            !trimmed.is_empty() && trimmed.len() <= 100 && !trimmed.chars().any(char::is_control),
            codes::INVALID_COMPUTER_NAME
        );
        Ok(trimmed.to_owned())
    }

    /// Set the device name reported to WeChat for every login and session
    /// renewal on this daemon. Call it before the account workers start.
    pub fn configure_computer_name(&self, name: &str) -> Result<()> {
        let checked = Self::check_computer_name(name)?;
        *self
            .computer_name
            .lock()
            .map_err(|_| anyhow::anyhow!("computer name configuration unavailable"))? =
            Some(checked);
        Ok(())
    }

    /// The configured device name reported to WeChat for this daemon.
    pub(crate) fn computer_name(&self) -> String {
        if let Ok(guard) = self.computer_name.lock() {
            if let Some(configured) = guard.as_ref() {
                return configured.clone();
            }
        }
        let hostname = std::env::var("HOSTNAME").ok();
        let computername = std::env::var("COMPUTERNAME").ok();
        let etc_hostname = read_etc_hostname();
        resolve_os_computer_name(
            hostname.as_deref(),
            computername.as_deref(),
            etc_hostname.as_deref(),
        )
        .unwrap_or_else(|| Self::derived_computer_name(self.store.server_id.as_bytes()))
    }
}

fn read_etc_hostname() -> Option<String> {
    #[cfg(unix)]
    {
        use std::io::Read as _;
        let file = std::fs::File::open("/etc/hostname").ok()?;
        let mut text = String::new();
        file.take(256).read_to_string(&mut text).ok()?;
        Some(text)
    }
    #[cfg(not(unix))]
    {
        None
    }
}

fn read_machine_id() -> Option<String> {
    #[cfg(unix)]
    {
        use std::io::Read as _;
        let file = std::fs::File::open("/etc/machine-id").ok()?;
        let mut text = String::new();
        file.take(128).read_to_string(&mut text).ok()?;
        let trimmed = text.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    }
    #[cfg(not(unix))]
    {
        None
    }
}

fn is_container_or_placeholder_hostname(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "localhost" | "localhost.localdomain" | "localhost.local" | "ip6-localhost" | "linux"
    ) || lower.starts_with("agent-wechat")
    {
        return true;
    }
    // Docker/Podman/containerd default hostnames are 12- or 64-character hex container IDs.
    matches!(lower.len(), 12 | 64) && lower.bytes().all(|b| b.is_ascii_hexdigit())
}

fn resolve_os_computer_name(
    env_hostname: Option<&str>,
    env_computername: Option<&str>,
    etc_hostname: Option<&str>,
) -> Option<String> {
    for candidate in [env_hostname, env_computername, etc_hostname]
        .into_iter()
        .flatten()
    {
        if let Ok(checked) = Core::check_computer_name(candidate) {
            if !is_container_or_placeholder_hostname(&checked) {
                return Some(checked);
            }
        }
    }
    None
}

fn resolve_default_computer_name(
    env_hostname: Option<&str>,
    env_computername: Option<&str>,
    etc_hostname: Option<&str>,
    machine_id: Option<&str>,
) -> String {
    if let Some(os_name) = resolve_os_computer_name(env_hostname, env_computername, etc_hostname) {
        return os_name;
    }
    let fallback_seed = machine_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            [env_hostname, env_computername, etc_hostname]
                .into_iter()
                .flatten()
                .map(str::trim)
                .find(|s| !s.is_empty())
        })
        .unwrap_or("agent-wechat-default");
    Core::derived_computer_name(fallback_seed.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        upstream::{LoginChallenge, Upstream, UpstreamKind},
        LoginRequest, LoginStrategy, Store,
    };
    use anyhow::Result;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};
    use wechat_error::ErrorCode;
    use wechat_protocol::{AccountState, DeviceProfile, Heartbeat, LoginStatus, NativeOptions};
    use wechat_store::Operation;

    const STALE_SESSION_KEY: u8 = 2;
    const RENEWED_SESSION_KEY: u8 = 77;
    // A guard against a hang, not a timing check.
    const WAIT_DEADLINE: Duration = Duration::from_secs(20);

    #[derive(Default)]
    struct RecordedNames {
        qr_logins: Mutex<Vec<String>>,
        saved_logins: Mutex<Vec<String>>,
        renewals: Mutex<Vec<String>>,
        reject_heartbeat: std::sync::atomic::AtomicBool,
        reached_upstream: tokio::sync::Notify,
    }

    struct StubChallenge;

    impl LoginChallenge for StubChallenge {
        fn qr_png(&self) -> &[u8] {
            &[]
        }
        fn expires_at(&self) -> u32 {
            u32::MAX
        }
        fn poll(
            &mut self,
            _deadline: Instant,
            _cancelled: Box<dyn Fn() -> bool + Send + Sync>,
        ) -> Result<LoginStatus> {
            Ok(LoginStatus::Cancelled)
        }
        fn complete(&mut self) -> Result<AccountState> {
            anyhow::bail!("unused")
        }
        fn refresh(&self) -> Result<Box<dyn LoginChallenge>> {
            anyhow::bail!("unused")
        }
    }

    impl Upstream for RecordedNames {
        fn kind(&self) -> UpstreamKind {
            UpstreamKind::Native
        }
        fn start_qr_login(
            &self,
            _account: &str,
            _options: NativeOptions,
            _device: DeviceProfile,
            computer_name: &str,
            _key_info: &[u8],
        ) -> Result<Box<dyn LoginChallenge>> {
            self.qr_logins
                .lock()
                .unwrap()
                .push(computer_name.to_owned());
            self.reached_upstream.notify_one();
            Ok(Box::new(StubChallenge))
        }
        fn start_saved_device_login(
            &self,
            _account: &str,
            _state: &AccountState,
            computer_name: &str,
        ) -> Result<Box<dyn LoginChallenge>> {
            self.saved_logins
                .lock()
                .unwrap()
                .push(computer_name.to_owned());
            self.reached_upstream.notify_one();
            Ok(Box::new(StubChallenge))
        }
        fn heartbeat(&self, state: &mut AccountState, _cursor: &[u8]) -> Result<Heartbeat> {
            let stale = state.session_key.as_slice() == [STALE_SESSION_KEY; 16];
            if stale {
                self.reached_upstream.notify_one();
            }
            if self
                .reject_heartbeat
                .load(std::sync::atomic::Ordering::SeqCst)
                && stale
            {
                return Err(wechat_protocol::ServiceRejected::new(
                    wechat_protocol::Service::Heartbeat,
                    -13,
                )
                .into());
            }
            Ok(Heartbeat {
                next_interval: 60,
                selector: 0,
            })
        }
        fn renew_session(&self, state: &AccountState, computer_name: &str) -> Result<AccountState> {
            let mut renewals = self.renewals.lock().unwrap();
            let call = u8::try_from(renewals.len()).unwrap();
            renewals.push(computer_name.to_owned());
            let mut next = state.clone();
            next.session_key
                .fill(RENEWED_SESSION_KEY.wrapping_add(call));
            Ok(next)
        }
    }

    fn saved_state() -> AccountState {
        AccountState {
            schema: 1,
            device: DeviceProfile::generate("UnifiedPCLinux x86_64".into()).unwrap(),
            uin: 42,
            own_username: "wxid_computer_name_test".into(),
            cookie: vec![1; 15],
            session_key: vec![STALE_SESSION_KEY; 16],
            request_key: vec![3; 24],
            response_key: vec![4; 24],
            auto_auth_key: wechat_protocol::protobuf::message(&[
                wechat_protocol::protobuf::bytes(1, &wechat_protocol::protobuf::buffer(&[5; 32])),
                wechat_protocol::protobuf::bytes(2, &wechat_protocol::protobuf::buffer(&[6; 16])),
            ])
            .unwrap(),
            key_info: vec![7; 8],
            database_password: vec![],
            auth_snapshot: Default::default(),
            long_host: "long.weixin.qq.com".into(),
            short_host: "short.weixin.qq.com".into(),
        }
    }

    async fn wait_terminal(
        core: &Core,
        upstream: &RecordedNames,
        account: &str,
        id: &str,
    ) -> Operation {
        // Wait until the spawned login task enters its upstream call (while
        // holding the account gate), then take the gate so the task has
        // persisted its terminal state and released its active registration.
        tokio::time::timeout(WAIT_DEADLINE, upstream.reached_upstream.notified())
            .await
            .unwrap_or_else(|_| {
                panic!(
                    "login operation did not reach upstream: {:?}",
                    core.store.operation(account, id)
                )
            });
        let gate = core.gate(account).unwrap();
        let guard = tokio::time::timeout(WAIT_DEADLINE, gate.lock())
            .await
            .unwrap_or_else(|_| {
                panic!(
                    "login operation did not release account gate: {:?}",
                    core.store.operation(account, id)
                )
            });
        drop(guard);
        let op = core.store.operation(account, id).unwrap();
        assert!(
            matches!(
                op.state.as_str(),
                "succeeded" | "failed" | "cancelled" | "expired" | "rejected" | "needs_login"
            ),
            "expected terminal login operation, got {} ({})",
            op.state,
            op.result
        );
        op
    }

    #[test]
    fn validates_trims_and_rejects_invalid_computer_names() {
        assert_eq!(
            Core::check_computer_name("  Home Server  ").unwrap(),
            "Home Server"
        );
        // 100 UTF-8 bytes is allowed (33 3-byte CJK chars + 1 ASCII char = 100 bytes).
        let exact_100 = format!("{}a", "机".repeat(33));
        assert_eq!(exact_100.len(), 100);
        assert_eq!(Core::check_computer_name(&exact_100).unwrap(), exact_100);

        let too_long_utf8 = format!("{}ab", "机".repeat(33));
        assert_eq!(too_long_utf8.len(), 101);
        for bad in [
            "",
            "   ",
            "\t\n",
            "bad\0name",
            "bad\nname",
            "bad\rname",
            "bad\tname",
            "bad\x1bname",
            &"a".repeat(101),
            &too_long_utf8,
        ] {
            let err = Core::check_computer_name(bad).unwrap_err();
            assert_eq!(
                ErrorCode::of(&err),
                Some(codes::INVALID_COMPUTER_NAME),
                "expected invalid_computer_name for {bad:?}"
            );
        }
    }

    #[test]
    fn default_computer_name_prefers_valid_os_hostname_and_derives_unique_fallback() {
        assert_eq!(
            resolve_default_computer_name(
                Some("  workstation-01  "),
                Some("WINBOX"),
                Some("etc-host\n"),
                None,
            ),
            "workstation-01"
        );
        assert_eq!(
            resolve_default_computer_name(Some("   "), Some("WINBOX"), Some("etc-host\n"), None),
            "WINBOX"
        );
        assert_eq!(
            resolve_default_computer_name(None, Some("bad\0host"), Some("my-linux-pc\n"), None),
            "my-linux-pc"
        );
        let too_long = "a".repeat(101);
        let derived = resolve_default_computer_name(
            Some(&too_long),
            Some(""),
            Some("   \n"),
            Some("machine-alpha"),
        );
        assert_ne!(derived.to_ascii_lowercase(), "linux");
        assert!(derived.starts_with("pc-") && derived.ends_with("-linux"));
        assert_eq!(derived, Core::derived_computer_name(b"machine-alpha"));
        let derived_other = resolve_default_computer_name(None, None, None, Some("machine-beta"));
        assert_ne!(derived, derived_other);
        assert!(Core::check_computer_name(&Core::default_computer_name()).is_ok());
    }

    #[tokio::test]
    async fn daemon_computer_name_governs_logins_and_renewals_and_ignores_request_override() {
        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("data");
        let store = Arc::new(Store::open(&data_path).unwrap());
        store.create_account("one").unwrap();
        let upstream = Arc::new(RecordedNames::default());
        let core = Core::with_upstream(store, None, upstream.clone()).unwrap();
        assert_eq!(
            core.computer_name(),
            Core::default_computer_name_for_data_dir(&data_path)
        );
        assert_ne!(core.computer_name().to_ascii_lowercase(), "linux");
        core.configure_computer_name("  Office Linux Box  ")
            .unwrap();
        assert_eq!(core.computer_name(), "Office Linux Box");

        // QR login ignores deprecated LoginRequest.computer_name and uses daemon config.
        let op = core
            .login(
                "one",
                LoginRequest {
                    strategy: LoginStrategy::Qr,
                    computer_name: Some("stale-client-name".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let done = wait_terminal(&core, &upstream, "one", &op.id).await;
        assert_eq!(done.state, "rejected");
        assert_eq!(
            upstream.qr_logins.lock().unwrap().as_slice(),
            ["Office Linux Box"]
        );

        // Saved-device login also uses the daemon's configured computer name.
        core.save_state("one", &saved_state()).unwrap();
        let op = core
            .login(
                "one",
                LoginRequest {
                    strategy: LoginStrategy::SavedDevice,
                    allow_qr: false,
                    computer_name: Some("agent-wechat".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let done = wait_terminal(&core, &upstream, "one", &op.id).await;
        assert_eq!(done.state, "rejected");
        assert_eq!(
            upstream.saved_logins.lock().unwrap().as_slice(),
            ["Office Linux Box"]
        );

        // Active-session resume renewal on heartbeat -13 uses the daemon's configured name.
        upstream
            .reject_heartbeat
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let op = core
            .login(
                "one",
                LoginRequest {
                    strategy: LoginStrategy::Auto,
                    computer_name: Some("ignored".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let done = wait_terminal(&core, &upstream, "one", &op.id).await;
        assert_eq!(done.state, "succeeded");
        assert_eq!(done.result["method"], "active_or_renewed");
        assert_eq!(core.account_status("one").unwrap()["authenticated"], true);
        assert_eq!(
            core.account_state("one").unwrap().session_key,
            [RENEWED_SESSION_KEY; 16]
        );
        assert_eq!(
            upstream.renewals.lock().unwrap().as_slice(),
            ["Office Linux Box"]
        );

        core.shutdown();
        core.wake_account("one");
        drop(
            tokio::time::timeout(WAIT_DEADLINE, core.lock_account("one"))
                .await
                .expect("account lock did not drain on shutdown")
                .unwrap(),
        );
    }

    #[test]
    fn default_computer_name_filters_docker_container_ids_localhost_linux_and_agent_wechat() {
        let c1 = resolve_default_computer_name(Some("a1b2c3d4e5f6"), None, None, None);
        let c2 = resolve_default_computer_name(Some("f6e5d4c3b2a1"), None, None, None);
        assert!(c1.starts_with("pc-") && c1.ends_with("-linux"));
        assert!(c2.starts_with("pc-") && c2.ends_with("-linux"));
        assert_ne!(c1, c2);
        let from_localhost = resolve_default_computer_name(
            Some("localhost"),
            Some("localhost.localdomain"),
            None,
            Some("install-1"),
        );
        assert_eq!(from_localhost, Core::derived_computer_name(b"install-1"));
        let from_literal_linux =
            resolve_default_computer_name(Some("Linux"), Some("linux"), None, Some("install-2"));
        assert_eq!(
            from_literal_linux,
            Core::derived_computer_name(b"install-2")
        );
        assert_ne!(from_literal_linux.to_ascii_lowercase(), "linux");
        assert_eq!(
            resolve_default_computer_name(
                Some("agent-wechat-pod-1"),
                None,
                Some("workstation-01"),
                None,
            ),
            "workstation-01"
        );
        assert_eq!(
            resolve_default_computer_name(Some("my-ubuntu-pc"), None, None, None),
            "my-ubuntu-pc"
        );
    }
}
