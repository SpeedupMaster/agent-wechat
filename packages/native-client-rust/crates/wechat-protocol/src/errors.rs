//! Typed failure reasons carried inside `anyhow::Error`. Messages stay the same
//! as before these types existed; the types let callers branch without parsing.
use anyhow::Result;

/// The response boundary that reported a non-zero service code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Service {
    /// Outer response envelope of an authenticated or prelogin request.
    NativeEnvelope,
    /// QR challenge creation.
    QrLogin,
    /// Polling an issued login challenge.
    LoginPoll,
    /// Confirmation push for a saved device.
    SavedDeviceLogin,
    /// Credential exchange that completes a login.
    AccountAuthentication,
    /// Session renewal with saved credentials.
    AutomaticAuthentication,
    /// Persistent-connection heartbeat.
    Heartbeat,
    /// Message sync.
    Sync,
    /// Contact lookup.
    Contact,
    /// Contact catalog sync.
    ContactSync,
    /// Initial contact catalog.
    ContactBootstrap,
    /// Group member roster.
    Room,
    /// Group catalog page.
    GroupMetadata,
    /// Avatar lookup.
    Avatar,
    /// Voice chunk download.
    Voice,
    /// Application attachment chunk download.
    AppAttachment,
    /// File upload reservation.
    FileUploadReservation,
    /// CDN credential bootstrap.
    CdnBootstrap,
    /// CDN download.
    CdnDownload,
    /// CDN upload.
    CdnUpload,
    /// Large-file upload.
    LargeFileUpload,
    /// H5 ticket request for Channels post lookups.
    ChannelsAuthorization,
    /// Authenticated page address for a Channels post.
    ChannelsPage,
    /// The H5 transfer proxy that carries Channels requests.
    Channels,
    /// The Channels post detail request carried by the proxy.
    ChannelsDetail,
    /// Moments timeline, detail and single-object actions.
    Moments,
    /// Favorites and notes synchronization/mutation service.
    Favorites,
    /// A group's invite QR code.
    GroupQrCode,
    /// A group's pinned messages: reading the list, pinning and unpinning.
    GroupPins,
    /// A change only a group's managers can make: its administrators, and
    /// whether new members need approval.
    GroupAdministration,
    /// Web page authorization (`geta8key` family).
    WebView,
    /// Per-contact typing ticket sync (`bypinfosynctypingcontactticket`).
    TypingTicketSync,
    /// Logged-in account's personal profile (`getprofile` and self oplogs).
    OwnProfile,
    /// Logged-in account's avatar upload (`uploadhdheadimg`).
    UploadAvatar,
    /// Logged-in account's personal QR code (`getqrcode`).
    OwnQrCode,
    /// Message reminders (`setmsgremind`, `getremind`).
    MessageReminders,
    /// Message translation and language detection (`gettranstext`, `textlangdetect`).
    Translation,
    /// Voice-to-text transcription (`checkvoicetrans`, `uploadvoicefortrans`, `getvoicetransres`).
    VoiceTranscription,
    /// Mini Program information and package addresses (`wxaattrsync`, `getwxacdndownloadurl`).
    MiniProgram,
    /// The result for one package, carried in an accepted `getwxacdndownloadurl` reply.
    MiniProgramPackage,
    /// Own 24-hour text status service (`modtextstatus`, icon catalog, self history, clear).
    TextStatus,
    /// Official Accounts service (`bizattrsync`, `clickcommand`, `subscribemsg`).
    Biz,
    /// WeChat ClawBot chats: message sync and contact records (`bypsync`,
    /// `bypgetcontact`).
    ClawBot,
    /// Custom stickers, sticker packs, sticker uploads and sticker sends.
    Sticker,
}

impl Service {
    /// Label used at the start of the error message.
    pub fn label(self) -> &'static str {
        match self {
            Self::NativeEnvelope => "Native envelope",
            Self::QrLogin => "QR service",
            Self::LoginPoll => "Login poll",
            Self::SavedDeviceLogin => "Saved-device login",
            Self::AccountAuthentication => "Account authentication",
            Self::AutomaticAuthentication => "Automatic authentication",
            Self::Heartbeat => "Heartbeat",
            Self::Sync => "Sync service",
            Self::Contact => "Contact service",
            Self::ContactSync => "Contact sync service",
            Self::ContactBootstrap => "Contact bootstrap",
            Self::Room => "Room service",
            Self::GroupMetadata => "Group metadata service",
            Self::Avatar => "Avatar service",
            Self::Voice => "Voice service",
            Self::AppAttachment => "Application attachment service",
            Self::FileUploadReservation => "File upload reservation",
            Self::CdnBootstrap => "CDN bootstrap",
            Self::CdnDownload => "CDN download",
            Self::CdnUpload => "CDN upload",
            Self::LargeFileUpload => "Large-file upload",
            Self::ChannelsAuthorization => "Channels authorization",
            Self::ChannelsPage => "Channels page",
            Self::Channels => "Channels service",
            Self::ChannelsDetail => "Channels detail",
            Self::Moments => "Moments service",
            Self::Favorites => "Favorites service",
            Self::GroupQrCode => "Group QR code",
            Self::GroupPins => "Group pins",
            Self::GroupAdministration => "Group administration",
            Self::WebView => "Web page authorization",
            Self::TypingTicketSync => "Typing ticket sync service",
            Self::OwnProfile => "Own profile service",
            Self::UploadAvatar => "Avatar upload service",
            Self::OwnQrCode => "Own QR code",
            Self::MessageReminders => "Message reminder service",
            Self::Translation => "Translation service",
            Self::VoiceTranscription => "Voice transcription service",
            Self::MiniProgram => "Mini Program service",
            Self::MiniProgramPackage => "Mini Program package",
            Self::TextStatus => "TextStatus service",
            Self::Biz => "Official account service",
            Self::ClawBot => "ClawBot service",
            Self::Sticker => "Sticker service",
        }
    }
}

/// A verified response carried a non-zero service code. The request reached the
/// service, so this error never shows that an operation was not submitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServiceRejected {
    /// Response boundary that reported the code.
    pub service: Service,
    /// Signed code returned by that boundary.
    pub code: i32,
}

impl ServiceRejected {
    /// Code the session boundaries return when they no longer accept the
    /// account's credentials.
    pub const SESSION_REJECTED: i32 = -13;
    /// Code returned when the account session was invalidated or kicked by another login.
    pub const FORCE_LOGOUT_SESSION_TIMEOUT: i32 = -100;
    /// Code returned when the business transport certificate has expired.
    pub const CERT_EXPIRED: i32 = -102;
    /// Code returned when WeChat requires security verification or restricted the account.
    pub const SECURITY_RESTRICTED: i32 = -106;
    /// Code returned when WeChat rejected a saved-device trust or forced the client offline.
    pub const FORCED_OFFLINE: i32 = -2017;
    /// Code returned when WeChat forced the client to log out due to risk or kickout.
    pub const FORCED_LOGOUT: i32 = -2023;
    /// Code returned when WeChat requests an IDC host redirection.
    pub const IDC_REDIRECT: i32 = -301;
    /// Code returned when WeChat rate-limits an operation ("operating too frequently").
    pub const RATE_LIMITED: i32 = -34;
    /// Code returned when WeChat rate-limits outbound sends.
    pub const SEND_RATE_LIMITED: i32 = -24;
    /// Code returned when WeChat requires anti-abuse verification / captcha.
    pub const VERIFICATION_REQUIRED: i32 = -44;
    /// Code returned when WeChat rejects an action as spam or abusive.
    pub const SPAM_REJECTED: i32 = -205;

    /// Build the error for one boundary and code.
    pub fn new(service: Service, code: i32) -> Self {
        Self { service, code }
    }

    /// Accept code zero and reject every other code.
    pub(crate) fn check(service: Service, code: i32) -> Result<()> {
        if code == 0 {
            Ok(())
        } else {
            Err(Self { service, code }.into())
        }
    }

    /// As [`Self::check`] for codes parsed as 64-bit text. A code outside the
    /// 32-bit range keeps the same message without the type.
    pub(crate) fn check_wide(service: Service, code: i64) -> Result<()> {
        match i32::try_from(code) {
            Ok(code) => Self::check(service, code),
            Err(_) => Err(anyhow::anyhow!("{} returned {code}", service.label())),
        }
    }

    /// Find this error anywhere in an error and its causes.
    pub fn find(error: &anyhow::Error) -> Option<&Self> {
        find(error)
    }

    /// True when a session boundary returned [`Self::SESSION_REJECTED`]. The
    /// account needs a new login or renewal; repeating the request cannot help.
    /// The same code from another boundary, such as the CDN, is not included.
    pub fn is_session_rejected(&self) -> bool {
        self.code == Self::SESSION_REJECTED && self.is_authenticated_boundary()
    }

    /// True when the response came from an authenticated account CGI boundary
    /// rather than a CDN or unauthenticated prelogin poll.
    fn is_authenticated_boundary(&self) -> bool {
        matches!(
            self.service,
            Service::NativeEnvelope
                | Service::Heartbeat
                | Service::Sync
                | Service::Contact
                | Service::ContactSync
                | Service::ContactBootstrap
                | Service::Room
                | Service::GroupMetadata
                | Service::GroupQrCode
                | Service::Avatar
                | Service::TypingTicketSync
                | Service::AppAttachment
                | Service::FileUploadReservation
                | Service::SavedDeviceLogin
                | Service::AccountAuthentication
                | Service::AutomaticAuthentication
                | Service::OwnProfile
                | Service::UploadAvatar
                | Service::OwnQrCode
                | Service::MessageReminders
                | Service::Translation
                | Service::VoiceTranscription
                | Service::GroupPins
                | Service::GroupAdministration
                | Service::MiniProgram
                | Service::TextStatus
                | Service::Biz
                | Service::ClawBot
                | Service::Moments
                | Service::Favorites
                | Service::WebView
                | Service::ChannelsAuthorization
                | Service::ChannelsPage
                | Service::Channels
                | Service::Sticker
        )
    }

    /// True when WeChat explicitly kicked the session offline or restricted the
    /// account (`-100`, `-106`, `-2017`, `-2023`). Callers must stop background
    /// traffic and sign out locally without retrying `AutoAuth`.
    pub fn is_force_logout(&self) -> bool {
        self.is_authenticated_boundary()
            && matches!(
                self.code,
                Self::FORCE_LOGOUT_SESSION_TIMEOUT
                    | Self::SECURITY_RESTRICTED
                    | Self::FORCED_OFFLINE
                    | Self::FORCED_LOGOUT
            )
    }

    /// True when WeChat reported a risk-control restriction, verification
    /// challenge, or anti-spam rejection (`-106`, `-2023`, `-44`, `-205`).
    pub fn is_risk_control(&self) -> bool {
        matches!(
            self.code,
            Self::SECURITY_RESTRICTED
                | Self::FORCED_LOGOUT
                | Self::VERIFICATION_REQUIRED
                | Self::SPAM_REJECTED
        )
    }

    /// True when WeChat reported a frequency limit or anti-abuse throttle
    /// (`-34`, `-24`, `-44`, `-205`). Callers should pause outbound operations
    /// with exponential cooldown rather than retrying immediately.
    pub fn is_rate_limited(&self) -> bool {
        matches!(
            self.code,
            Self::RATE_LIMITED
                | Self::SEND_RATE_LIMITED
                | Self::VERIFICATION_REQUIRED
                | Self::SPAM_REJECTED
        )
    }

    /// True when WeChat rejected the business transport certificate (`-102`).
    pub fn is_cert_expired(&self) -> bool {
        self.code == Self::CERT_EXPIRED
    }

    /// True when WeChat requested an IDC host redirection (`-301`).
    pub fn is_idc_redirect(&self) -> bool {
        self.code == Self::IDC_REDIRECT
    }
}

impl std::fmt::Display for ServiceRejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} returned {}", self.service.label(), self.code)
    }
}

impl std::error::Error for ServiceRejected {}

/// The CDN answered a request with an HTTP status other than 200.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CdnHttpStatus {
    /// The HTTP status.
    pub status: u16,
}

impl CdnHttpStatus {
    /// Find this error anywhere in an error and its causes.
    pub fn find(error: &anyhow::Error) -> Option<&Self> {
        find(error)
    }

    /// True for a status from 400 to 499: the CDN refused the request without
    /// acting on it.
    pub fn is_refusal(&self) -> bool {
        (400..500).contains(&self.status)
    }
}

impl std::fmt::Display for CdnHttpStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "CDN HTTP status {}", self.status)
    }
}

impl std::error::Error for CdnHttpStatus {}

/// True when the error shows that the service no longer accepts the account's
/// session: a [`ServiceRejected`] for which
/// [`ServiceRejected::is_session_rejected`] holds, or an
/// [`OpenImServiceError`](crate::OpenImServiceError) with the same code.
pub fn is_session_rejected(error: &anyhow::Error) -> bool {
    ServiceRejected::find(error).is_some_and(ServiceRejected::is_session_rejected)
        || find::<crate::OpenImServiceError>(error)
            .is_some_and(|failure| failure.service_code == ServiceRejected::SESSION_REJECTED)
}

/// True when the error shows WeChat forced the session offline or restricted
/// the account (`-100`, `-106`, `-2017`, `-2023`). Callers must stop retrying
/// and must not attempt `AutoAuth`.
pub fn is_force_logout(error: &anyhow::Error) -> bool {
    ServiceRejected::find(error).is_some_and(ServiceRejected::is_force_logout)
        || find::<crate::OpenImServiceError>(error).is_some_and(|failure| {
            matches!(
                failure.service_code,
                ServiceRejected::FORCE_LOGOUT_SESSION_TIMEOUT
                    | ServiceRejected::SECURITY_RESTRICTED
                    | ServiceRejected::FORCED_OFFLINE
                    | ServiceRejected::FORCED_LOGOUT
            )
        })
}

/// True when the error carries a WeChat risk-control or verification code
/// (`-106`, `-2023`, `-44`, `-205`).
pub fn is_risk_control(error: &anyhow::Error) -> bool {
    ServiceRejected::find(error).is_some_and(ServiceRejected::is_risk_control)
        || find::<crate::OpenImServiceError>(error).is_some_and(|failure| {
            matches!(
                failure.service_code,
                ServiceRejected::SECURITY_RESTRICTED
                    | ServiceRejected::FORCED_LOGOUT
                    | ServiceRejected::VERIFICATION_REQUIRED
                    | ServiceRejected::SPAM_REJECTED
            )
        })
}

/// True when the error carries a WeChat rate-limit or anti-spam throttle code
/// (`-34`, `-24`, `-44`, `-205`).
pub fn is_rate_limited(error: &anyhow::Error) -> bool {
    ServiceRejected::find(error).is_some_and(ServiceRejected::is_rate_limited)
        || find::<crate::OpenImServiceError>(error).is_some_and(|failure| {
            matches!(
                failure.service_code,
                ServiceRejected::RATE_LIMITED
                    | ServiceRejected::SEND_RATE_LIMITED
                    | ServiceRejected::VERIFICATION_REQUIRED
                    | ServiceRejected::SPAM_REJECTED
            )
        })
}

/// Why the account owner ended a request or a notification wait. This says
/// nothing about whether bytes were sent; check
/// [`NativeRequestNotSubmitted`](crate::NativeRequestNotSubmitted) for that.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum AccountInterrupted {
    /// The account was stopped, shut down or reserved for logout. A background
    /// loop should end quietly.
    Stopped,
    /// The credentials were moved out with `quiesce_and_export`. This client
    /// can no longer be used.
    Transferred,
    /// A renewal accepted newer credentials. Open a new notification
    /// connection, or repeat a request that was not submitted.
    CredentialsSuperseded,
}

impl AccountInterrupted {
    /// Find this reason anywhere in an error and its causes.
    pub fn find(error: &anyhow::Error) -> Option<Self> {
        find(error).copied()
    }

    /// The typed reason with the given message shown in front of it.
    pub(crate) fn because(self, message: &'static str) -> anyhow::Error {
        anyhow::Error::new(self).context(message)
    }
}

impl std::fmt::Display for AccountInterrupted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Stopped => "Account stopped",
            Self::Transferred => "Account state transferred",
            Self::CredentialsSuperseded => "Account credentials superseded",
        })
    }
}

impl std::error::Error for AccountInterrupted {}

pub(crate) fn find<T: std::error::Error + Send + Sync + 'static>(
    error: &anyhow::Error,
) -> Option<&T> {
    error
        .downcast_ref::<T>()
        .or_else(|| error.chain().find_map(|cause| cause.downcast_ref::<T>()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_rejection_depends_on_the_boundary_and_the_exact_code() {
        for service in [
            Service::NativeEnvelope,
            Service::Heartbeat,
            Service::Sync,
            Service::Contact,
            Service::ContactSync,
            Service::Room,
            Service::AppAttachment,
            Service::SavedDeviceLogin,
            Service::AccountAuthentication,
            Service::AutomaticAuthentication,
            Service::OwnProfile,
            Service::UploadAvatar,
            Service::OwnQrCode,
            Service::MessageReminders,
            Service::Translation,
            Service::VoiceTranscription,
            Service::GroupPins,
            Service::GroupAdministration,
            Service::MiniProgram,
            Service::TextStatus,
            Service::Biz,
        ] {
            assert!(is_session_rejected(
                &ServiceRejected::new(service, -13).into()
            ));
            assert!(!is_session_rejected(
                &ServiceRejected::new(service, -130).into()
            ));
        }
        for service in [
            Service::CdnBootstrap,
            Service::Voice,
            Service::LoginPoll,
            Service::MiniProgramPackage,
        ] {
            assert!(!is_session_rejected(
                &ServiceRejected::new(service, -13).into()
            ));
        }
        assert!(is_session_rejected(
            &anyhow::Error::new(crate::OpenImServiceError { service_code: -13 }).context("lookup")
        ));
        assert!(!is_session_rejected(&anyhow::anyhow!(
            "Heartbeat returned -13"
        )));
    }

    #[test]
    fn force_logout_risk_control_and_rate_limit_codes_are_classified() {
        for service in [
            Service::Moments,
            Service::Favorites,
            Service::Sticker,
            Service::WebView,
            Service::Channels,
        ] {
            assert!(is_session_rejected(
                &ServiceRejected::new(service, -13).into()
            ));
        }
        for code in [-100, -106, -2017, -2023] {
            let err: anyhow::Error = ServiceRejected::new(Service::Sync, code).into();
            assert!(is_force_logout(&err), "code {code}");
            assert!(!is_session_rejected(&err), "code {code}");
        }
        for code in [-106, -2023, -44, -205] {
            let err: anyhow::Error = ServiceRejected::new(Service::Sync, code).into();
            assert!(is_risk_control(&err), "code {code}");
        }
        for code in [-34, -24, -44, -205] {
            let err: anyhow::Error = ServiceRejected::new(Service::Sync, code).into();
            assert!(is_rate_limited(&err), "code {code}");
        }
        assert!(ServiceRejected::new(Service::NativeEnvelope, -102).is_cert_expired());
        assert!(ServiceRejected::new(Service::NativeEnvelope, -301).is_idc_redirect());
    }
}
