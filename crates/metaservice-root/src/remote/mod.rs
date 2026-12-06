//! Remote SSH runtime: host key pinning, private ssh-agent, subprocess runner,
//! tunnel supervisor, agent build discovery, Connect/Verify/Fix/Install/Remove services, and routes.

pub mod agent_builds;
pub mod fix_service;
pub mod host_key_pins;
pub mod install_service;
pub mod removal;
pub mod routes;
pub mod service;
pub mod ssh_agent;
pub mod ssh_process;
pub mod tunnels;

pub use agent_builds::{AgentBuildOffers, AgentBuilds, SshHelperUpdater};
pub use fix_service::RemoteFixService;
pub use host_key_pins::{resolve_ipv4, HostKeyPins, PinStatus};
pub use install_service::{InstallJob, PlanPreview, RemoteInstallService};
pub use routes::router;
pub use service::{ProbeResult, RemoteService, VerifyResult};
pub use ssh_agent::SshAgentHost;
pub use ssh_process::{RemoteSsh, SshBins, SshCredentials, SshProcess, SshProcessFailure, SshResult};
pub use tunnels::{TunnelPorts, TunnelStatus, TunnelSupervisor};

use crate::http::ApiFailure;
use axum::http::StatusCode;
use root_core::remote::missing::missing_failure::MissingFailure;
use root_core::remote::ssh_arguments::SshAuth;
use root_core::remote::ssh_errors::{SshErrorKind, SshErrors};

/// Why a remote SSH operation stopped, in operator-facing words. Never carries a password.
#[derive(Debug, Clone)]
pub enum RemoteFailure {
    NotAllowed,
    Unreachable,
    NoHostKey,
    HostKeyChanged,
    FingerprintMismatch,
    LoginRefused,
    PasswordNotAccepted,
    KeyNotAccepted,
    NoAnswer,
    TimedOut,
    NoSsh,
    TooManyTries,
    Closed,
    MachineExists,
    InstallRunning,
    NotRemote,
    BadOptions(String),
    FixUnavailable,
    Missing(MissingFailure),
}

impl RemoteFailure {
    pub fn api(&self) -> ApiFailure {
        match self {
            Self::NotAllowed => ApiFailure::new(
                StatusCode::BAD_REQUEST,
                "remote_not_allowed",
                "that address is not a usable target (loopback is refused unless the server allows it)",
            ),
            Self::Unreachable => ApiFailure::new(
                StatusCode::BAD_GATEWAY,
                "remote_unreachable",
                "cannot reach that computer: check its address and that SSH (Remote Login) is on",
            ),
            Self::NoHostKey => ApiFailure::new(
                StatusCode::BAD_GATEWAY,
                "remote_no_host_key",
                "that computer did not show an SSH host key: is SSH (Remote Login) on, and is the port right?",
            ),
            Self::HostKeyChanged => ApiFailure::conflict(
                "remote_host_key_changed",
                "that computer's SSH host key is not the one we trusted before. Nothing was changed; check that it is the right computer",
            ),
            Self::FingerprintMismatch => ApiFailure::conflict(
                "remote_fingerprint_mismatch",
                "the host key is not the one you confirmed. Start again from the first step",
            ),
            Self::LoginRefused => ApiFailure::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "remote_login_refused",
                "the login was refused: check the user name and the password",
            ),
            Self::PasswordNotAccepted => ApiFailure::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "remote_login_refused",
                "the login was refused: that computer only accepts keys over SSH, not passwords, so no password can work. Use a key instead",
            ),
            Self::KeyNotAccepted => ApiFailure::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "remote_login_refused",
                "the login was refused: that computer does not have MetaService's key yet. Add the key to ~/.ssh/authorized_keys of that user, then try again",
            ),
            Self::NoAnswer => ApiFailure::new(
                StatusCode::BAD_GATEWAY,
                "remote_no_answer",
                "logged in, but the computer did not answer the check the way a Mac or a Linux computer does",
            ),
            Self::TimedOut => ApiFailure::new(
                StatusCode::GATEWAY_TIMEOUT,
                "remote_timeout",
                "the computer did not answer in time",
            ),
            Self::NoSsh => ApiFailure::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "remote_no_ssh",
                "the ssh program is missing on the control plane computer",
            ),
            Self::Closed => ApiFailure::new(
                StatusCode::BAD_GATEWAY,
                "remote_closed",
                "that computer closed the connection. It may be blocking repeated login attempts (OpenSSH does that after a failed login): wait a minute and try again",
            ),
            Self::MachineExists => ApiFailure::conflict(
                "machine_exists",
                "a machine with that name is already added",
            ),
            Self::InstallRunning => ApiFailure::conflict(
                "install_running",
                "another install is still running",
            ),
            Self::NotRemote => ApiFailure::new(
                StatusCode::NOT_FOUND,
                "not_found",
                "that machine was not added over SSH (or it was removed since), so there is no saved login to check it with",
            ),
            Self::BadOptions(msg) => ApiFailure::invalid(msg),
            Self::FixUnavailable => ApiFailure::conflict(
                "remote_fix_unavailable",
                "MetaService cannot install that for you on this computer. Use the To fix line instead",
            ),
            Self::Missing(failure) => missing_api(failure),
            Self::TooManyTries => ApiFailure::new(
                StatusCode::TOO_MANY_REQUESTS,
                "remote_too_many_tries",
                "too many tries on that computer. Wait a minute: repeated logins look like an attack on the network",
            ),
        }
    }

    pub fn audit_name(&self) -> String {
        match self {
            Self::Missing(failure) => failure.audit_name().to_owned(),
            Self::NotAllowed => "notAllowed".to_owned(),
            Self::Unreachable => "unreachable".to_owned(),
            Self::NoHostKey => "noHostKey".to_owned(),
            Self::HostKeyChanged => "hostKeyChanged".to_owned(),
            Self::FingerprintMismatch => "fingerprintMismatch".to_owned(),
            Self::LoginRefused => "loginRefused".to_owned(),
            Self::PasswordNotAccepted => "passwordNotAccepted".to_owned(),
            Self::KeyNotAccepted => "keyNotAccepted".to_owned(),
            Self::NoAnswer => "noAnswer".to_owned(),
            Self::TimedOut => "timedOut".to_owned(),
            Self::NoSsh => "noSsh".to_owned(),
            Self::TooManyTries => "tooManyTries".to_owned(),
            Self::Closed => "closed".to_owned(),
            Self::MachineExists => "machineExists".to_owned(),
            Self::InstallRunning => "installRunning".to_owned(),
            Self::NotRemote => "notRemote".to_owned(),
            Self::BadOptions(_) => "badOptions".to_owned(),
            Self::FixUnavailable => "fixUnavailable".to_owned(),
        }
    }

    pub fn from_ssh(errors: &str, status: i32, auth: Option<&SshAuth>) -> Self {
        match SshErrors::classify(status, errors) {
            SshErrorKind::LoginRefused => refusal(errors, auth),
            SshErrorKind::HostKeyChanged => Self::HostKeyChanged,
            SshErrorKind::Unreachable => Self::Unreachable,
            SshErrorKind::Closed => Self::Closed,
            SshErrorKind::Other => Self::NoAnswer,
        }
    }
}

fn refusal(errors: &str, auth: Option<&SshAuth>) -> RemoteFailure {
    if !SshErrors::offers_only_keys(errors) {
        return RemoteFailure::LoginRefused;
    }
    match auth {
        Some(SshAuth::Password) => RemoteFailure::PasswordNotAccepted,
        Some(SshAuth::Key { .. }) => RemoteFailure::KeyNotAccepted,
        None => RemoteFailure::LoginRefused,
    }
}

fn missing_api(failure: &MissingFailure) -> ApiFailure {
    match failure {
        MissingFailure::Stopped(_) | MissingFailure::Unknown => {
            ApiFailure::new(StatusCode::BAD_GATEWAY, "remote_install_failed", failure.message())
        }
        _ => ApiFailure::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "remote_sudo_refused",
            failure.message(),
        ),
    }
}
