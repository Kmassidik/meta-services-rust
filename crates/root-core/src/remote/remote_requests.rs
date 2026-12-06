//! The requests of Connect, Verify, Add, Plan and Remove, read strictly from JSON bodies.

use super::host_keys::HostKeys;
use super::remote_install_options::{RemoteInstallError, RemoteInstallOptions};
use super::remote_login_target::RemoteLoginTarget;
use super::remote_target::{RemoteTarget, RemoteTargetError};
use crate::installs::MachineSettings;
use crate::strict::{InputError, StrictObject};

const HOST_MAX: usize = 253;
const USER_MAX: usize = 32;
const FINGERPRINT_MAX: usize = 80;
const PATH_MAX: usize = 200;
const PORT_RANGE: std::ops::RangeInclusive<i64> = 1..=65535;
const AGENT_PORT_RANGE: std::ops::RangeInclusive<i64> = 1024..=65000;
const PROBE_USER: &str = "probe";

/// Step one of Connect: ask a computer for its SSH host key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeRequest {
    pub target: RemoteTarget,
}

impl ProbeRequest {
    pub fn new(body: &[u8]) -> Result<Self, InputError> {
        let object = StrictObject::from_slice(body, &["host", "port"])?;
        Ok(Self { target: Self::target(&object, PROBE_USER)? })
    }

    pub(super) fn target(object: &StrictObject, user: &str) -> Result<RemoteTarget, InputError> {
        let host = object.string("host", None, 1, HOST_MAX)?;
        let port = if object.has("port") { Some(object.int("port", PORT_RANGE)?) } else { None };
        RemoteTarget::new(&host, port, user).map_err(|e| match e {
            RemoteTargetError::BadHost => InputError::new("host must be an address or a host name"),
            RemoteTargetError::BadUser => InputError::new("user is not a valid account name"),
            RemoteTargetError::BadPort => InputError::new("port must be 1 to 65535"),
            RemoteTargetError::OutsideNetwork => InputError::new("host is outside the network"),
        })
    }
}

#[derive(Clone, PartialEq, Eq)]
pub enum Login {
    Password(String),
    ParentKey,
}

impl std::fmt::Debug for Login {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Login::Password(_) => f.write_str("Password(<hidden>)"),
            Login::ParentKey => f.write_str("ParentKey"),
        }
    }
}

/// The part of a login request that Verify and Add share.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteLoginRequest {
    pub target: RemoteTarget,
    pub login: Login,
    pub fingerprint: String,
}

impl RemoteLoginRequest {
    pub const LONGEST_PASSWORD: usize = 256;
    pub const FIELDS: [&'static str; 6] = ["host", "port", "user", "password", "use_key", "fingerprint"];

    pub(super) fn new(object: &StrictObject) -> Result<Self, InputError> {
        let (target, fingerprint) = Self::typed(object)?;
        let login = Self::login(object)?;
        Ok(Self { target, login, fingerprint })
    }

    /// Where, as whom, and the host key the operator confirmed.
    pub(super) fn typed(object: &StrictObject) -> Result<(RemoteTarget, String), InputError> {
        let user = object.string("user", None, 1, USER_MAX)?;
        let fingerprint = object.string("fingerprint", None, 0, FINGERPRINT_MAX)?;
        if !HostKeys::is_fingerprint(&fingerprint) {
            return Err(InputError::new("fingerprint is not an SHA256 host key fingerprint"));
        }
        Ok((ProbeRequest::target(object, &user)?, fingerprint))
    }

    /// Just how: a password used once, or the parent's own key.
    pub(super) fn login(object: &StrictObject) -> Result<Login, InputError> {
        let use_key = if object.has("use_key") { object.bool("use_key")? } else { false };
        let password = object.optional_string("password", Self::LONGEST_PASSWORD)?.unwrap_or_default();
        match (use_key, password.is_empty()) {
            (true, true) => Ok(Login::ParentKey),
            (false, false) => Ok(Login::Password(password)),
            (true, false) => Err(InputError::new("give a password or use the key, not both")),
            (false, true) => Err(InputError::new("give a password, or use the parent's key")),
        }
    }
}

/// Step two of Connect: log in and read what the computer is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyRequest {
    pub target: RemoteLoginTarget,
    pub login: Login,
}

impl VerifyRequest {
    pub fn new(body: &[u8]) -> Result<Self, InputError> {
        let mut allowed: Vec<&str> = RemoteLoginRequest::FIELDS.to_vec();
        allowed.push(RemoteLoginTarget::MACHINE_FIELD);
        let object = StrictObject::from_slice(body, &allowed)?;
        Ok(Self { target: RemoteLoginTarget::parse(&object)?, login: RemoteLoginRequest::login(&object)? })
    }
}

/// What the operator may change about the install, besides the machine's own settings.
#[derive(Debug, Clone, PartialEq)]
pub struct InstallChoices {
    pub name: String,
    pub box_dir: Option<String>,
    pub ssh_directory: Option<String>,
    pub agent_port: Option<i64>,
    pub install_key: bool,
    pub chat: bool,
    pub settings: MachineSettings,
}

impl InstallChoices {
    const OWN_FIELDS: [&'static str; 6] = ["name", "box", "ssh_dir", "agent_port", "install_key", "chat"];

    pub(super) fn fields() -> Vec<&'static str> {
        let mut all: Vec<&'static str> = Self::OWN_FIELDS.to_vec();
        all.extend(MachineSettings::FIELDS.iter().copied());
        all
    }

    pub(super) fn new(object: &StrictObject) -> Result<Self, InputError> {
        Ok(Self {
            name: object.id("name")?,
            box_dir: Self::plain_path(object, "box")?,
            ssh_directory: Self::plain_path(object, "ssh_dir")?,
            agent_port: if object.has("agent_port") { Some(object.int("agent_port", AGENT_PORT_RANGE)?) } else { None },
            install_key: if object.has("install_key") { object.bool("install_key")? } else { true },
            chat: if object.has("chat") { object.bool("chat")? } else { false },
            settings: MachineSettings::from_strict(object)?,
        })
    }

    fn plain_path(object: &StrictObject, key: &str) -> Result<Option<String>, InputError> {
        let Some(path) = object.optional_string(key, PATH_MAX)? else { return Ok(None) };
        if !RemoteInstallOptions::is_plain_path(&path) {
            return Err(InputError::new(format!("{key} must be a plain absolute path (letters, digits and . _ @ + / - only)")));
        }
        Ok(Some(path))
    }

    /// The options for a computer whose home folder and engine are known, with these choices on top
    /// of the defaults. Checked, so a bad path or port stops here.
    pub fn options(&self, home: &str, engine: &str, root_url: &str) -> Result<RemoteInstallOptions, RemoteInstallError> {
        let mut value = RemoteInstallOptions::defaults(&self.name, home, engine, root_url, Some(self.settings.clone()));
        if let Some(b) = &self.box_dir {
            value.box_dir = b.clone();
        }
        if let Some(s) = &self.ssh_directory {
            value.ssh_directory = s.clone();
        }
        if let Some(p) = self.agent_port {
            value.agent_port = p;
        }
        value.install_key = self.install_key;
        value.chat = self.chat;
        value.validated()
    }
}

/// "Add machine" for another computer: the login of Verify plus the choices.
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteAddRequest {
    pub login: RemoteLoginRequest,
    pub choices: InstallChoices,
}

impl RemoteAddRequest {
    pub fn new(body: &[u8]) -> Result<Self, InputError> {
        let mut allowed: Vec<&str> = RemoteLoginRequest::FIELDS.to_vec();
        allowed.extend(InstallChoices::fields());
        let object = StrictObject::from_slice(body, &allowed)?;
        Ok(Self { login: RemoteLoginRequest::new(&object)?, choices: InstallChoices::new(&object)? })
    }
}

/// "What will change", asked before Add: the plan for a computer, with no login and no change.
#[derive(Debug, Clone, PartialEq)]
pub struct PlanRequest {
    pub host: String,
    pub home: String,
    pub is_mac: bool,
    pub choices: InstallChoices,
}

impl PlanRequest {
    pub fn new(body: &[u8]) -> Result<Self, InputError> {
        let mut allowed: Vec<&str> = InstallChoices::fields();
        allowed.extend(["host", "home", "os"]);
        let object = StrictObject::from_slice(body, &allowed)?;
        let host = object.string("host", None, 1, HOST_MAX)?;
        let home = object.string("home", None, 0, PATH_MAX)?;
        if !RemoteInstallOptions::is_plain_path(&home) {
            return Err(InputError::new("home is not a plain absolute path"));
        }
        let is_mac = object.choice("os", &["Darwin", "Linux"])? == "Darwin";
        Ok(Self { host, home, is_mac, choices: InstallChoices::new(&object)? })
    }
}

/// Removing a machine that was installed over SSH: log in once more, or only forget it here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteRemoveRequest {
    pub forget_only: bool,
    pub login: Option<Login>,
}

impl RemoteRemoveRequest {
    pub fn new(body: &[u8]) -> Result<Self, InputError> {
        let object = StrictObject::from_slice(body, &["password", "use_key", "forget_only"])?;
        let forget_only = if object.has("forget_only") { object.bool("forget_only")? } else { false };
        let use_key = if object.has("use_key") { object.bool("use_key")? } else { false };
        let password = object.optional_string("password", RemoteLoginRequest::LONGEST_PASSWORD)?.unwrap_or_default();
        let login = match (forget_only, use_key, password.is_empty()) {
            (true, false, true) => None,
            (true, _, _) => return Err(InputError::new("forgetting only needs no login")),
            (false, true, true) => Some(Login::ParentKey),
            (false, false, false) => Some(Login::Password(password)),
            (false, true, false) => return Err(InputError::new("give a password or use the key, not both")),
            (false, false, true) => return Err(InputError::new("give a password, or use the parent's key, or choose to forget only")),
        };
        Ok(Self { forget_only, login })
    }
}

#[cfg(test)]
#[path = "remote_requests_tests.rs"]
mod tests;
