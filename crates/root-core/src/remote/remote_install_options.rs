//! Everything the install needs to know, checked before any plan is made.
//! A path is absolute and made only of plain characters, so it is safe in a script.

use crate::installs::MachineSettings;
use crate::strict::Ids;
use regex::Regex;
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Isolation {
    /// A folder of the SSH user: nothing else is touched, no admin rights needed.
    Folder,
    /// A user of its own and a service: needs admin rights (sudo).
    DedicatedUser,
}

impl Isolation {
    pub fn raw_value(&self) -> &'static str {
        match self {
            Isolation::Folder => "folder",
            Isolation::DedicatedUser => "dedicated_user",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteInstallError {
    BadPath(String),
    BadPort(String),
    NotAvailable(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct RemoteInstallOptions {
    pub name: String,
    pub level: Isolation,
    pub box_dir: String,
    pub ssh_directory: String,
    pub agent_port: i64,
    pub engine: String,
    pub root_url: String,
    pub install_key: bool,
    pub settings: MachineSettings,
    pub chat: bool,
    /// Loopback port on that computer that leads back to the parent. None for this computer.
    pub reverse_port: Option<i64>,
}

const PATH_PATTERN: &str = r"^/[A-Za-z0-9._@+/-]{1,200}$";
const MIN_AGENT_PORT: i64 = 1024;
const MAX_AGENT_PORT: i64 = 65000;
const ENGINES: [&str; 3] = ["apple", "incus", "simulated"];

fn path_pattern() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(PATH_PATTERN).expect("path pattern"))
}

impl RemoteInstallOptions {
    pub const DEFAULT_AGENT_PORT: i64 = 9101;
    pub const CHAT_PORT_OFFSET: i64 = 99;
    pub const BOX_FOLDER_NAME: &'static str = "metaservice-box";

    pub fn chat_port(&self) -> i64 {
        self.agent_port + Self::CHAT_PORT_OFFSET
    }

    pub fn defaults(name: &str, home: &str, engine: &str, root_url: &str, settings: Option<MachineSettings>) -> Self {
        Self {
            name: name.to_string(),
            level: Isolation::Folder,
            box_dir: format!("{home}/{}", Self::BOX_FOLDER_NAME),
            ssh_directory: format!("{home}/.ssh"),
            agent_port: Self::DEFAULT_AGENT_PORT,
            engine: engine.to_string(),
            root_url: root_url.to_string(),
            install_key: true,
            settings: settings.unwrap_or_default(),
            chat: false,
            reverse_port: None,
        }
    }

    /// Refuses what could be unsafe or unsupported.
    pub fn validated(self) -> Result<Self, RemoteInstallError> {
        if !Ids::is_valid(&self.name) {
            return Err(RemoteInstallError::BadPath("the machine name".into()));
        }
        for (label, path) in [("the box folder", &self.box_dir), ("the ssh folder", &self.ssh_directory)] {
            if !Self::is_plain_path(path) {
                return Err(RemoteInstallError::BadPath(label.into()));
            }
        }
        if !(MIN_AGENT_PORT..=MAX_AGENT_PORT).contains(&self.agent_port) {
            return Err(RemoteInstallError::BadPort("the Agent port must be 1024 to 65000".into()));
        }
        if !ENGINES.contains(&self.engine.as_str()) {
            return Err(RemoteInstallError::NotAvailable("the engine is apple, incus or simulated".into()));
        }
        if self.level != Isolation::Folder {
            return Err(RemoteInstallError::NotAvailable("a user of its own is not available yet".into()));
        }
        Ok(self)
    }

    pub fn is_plain_path(path: &str) -> bool {
        if !path_pattern().is_match(path) || path.contains("//") || path == "/" {
            return false;
        }
        !path.split('/').any(|p| p == ".." || p == ".")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(change: impl FnOnce(&mut RemoteInstallOptions)) -> RemoteInstallOptions {
        let mut v = RemoteInstallOptions::defaults("office-mini", "/Users/kurnia", "apple", "http://192.168.100.40:9102", None);
        change(&mut v);
        v
    }

    #[test]
    fn defaults_put_the_box_and_the_key_in_the_home() {
        let v = options(|_| {}).validated().unwrap();
        assert_eq!(v.box_dir, "/Users/kurnia/metaservice-box");
        assert_eq!(v.ssh_directory, "/Users/kurnia/.ssh");
        assert_eq!((v.agent_port, v.chat_port()), (9101, 9200));
        assert_eq!(v.level, Isolation::Folder);
        assert!(v.install_key);
    }

    #[test]
    fn only_plain_absolute_paths_pass() {
        for good in ["/Users/kurnia/metaservice-box", "/home/build/a.b/c_d", "/opt/x+y@z"] {
            assert!(RemoteInstallOptions::is_plain_path(good), "{good}");
        }
        let long = format!("/{}", "a".repeat(201));
        for bad in ["relative/path", "", "/", "/a/../b", "/a/./b", "/a//b", "/a b", "/a'b", "/a;b", "/a$b", "/a`b", "/a\nb", "~/x", long.as_str()] {
            assert!(!RemoteInstallOptions::is_plain_path(bad), "{bad}");
        }
        assert!(options(|o| o.box_dir = "/a b".into()).validated().is_err());
        assert!(options(|o| o.ssh_directory = "/a;b".into()).validated().is_err());
    }

    #[test]
    fn name_port_and_engine_are_checked() {
        assert!(options(|o| o.name = "Bad Name".into()).validated().is_err());
        assert!(options(|o| o.name = "a/b".into()).validated().is_err());
        for port in [0, 80, 1023, 65001] {
            assert!(options(|o| o.agent_port = port).validated().is_err(), "{port}");
        }
        assert_eq!(options(|o| o.agent_port = 9111).validated().unwrap().chat_port(), 9210);
        assert!(options(|o| o.engine = "docker".into()).validated().is_err());
        assert!(options(|o| o.engine = "simulated".into()).validated().is_ok());
    }

    #[test]
    fn a_user_of_its_own_is_not_available_yet() {
        assert!(options(|o| o.level = Isolation::DedicatedUser).validated().is_err());
    }
}
