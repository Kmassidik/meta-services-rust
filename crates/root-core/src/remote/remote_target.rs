//! The computer the operator wants to connect to. Checked before anything touches the network.
//! A host or user that starts with "-" is refused, so it can never be read as an ssh option.

use crate::net::Ipv4;
use regex::Regex;
use std::collections::HashSet;
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteTargetError {
    BadHost,
    BadPort,
    BadUser,
    OutsideNetwork,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteTarget {
    pub host: String,
    pub port: i64,
    pub user: String,
}

const HOST_PATTERN: &str = r"^[A-Za-z0-9]([A-Za-z0-9.-]{0,251}[A-Za-z0-9])?$";
const USER_PATTERN: &str = r"^[A-Za-z_][A-Za-z0-9_.-]{0,31}$";
const MAX_PORT: i64 = 65535;

fn host_name() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(HOST_PATTERN).expect("host pattern"))
}

fn user_name() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(USER_PATTERN).expect("user pattern"))
}

impl RemoteTarget {
    pub const DEFAULT_PORT: i64 = 22;

    pub fn new(host: &str, port: Option<i64>, user: &str) -> Result<Self, RemoteTargetError> {
        let trimmed = host.trim_matches(|c| c == ' ' || c == '\t');
        if !host_name().is_match(trimmed) {
            return Err(RemoteTargetError::BadHost);
        }
        if !user_name().is_match(user) {
            return Err(RemoteTargetError::BadUser);
        }
        let chosen = port.unwrap_or(Self::DEFAULT_PORT);
        if !(1..=MAX_PORT).contains(&chosen) {
            return Err(RemoteTargetError::BadPort);
        }
        Ok(Self {
            host: trimmed.to_lowercase(),
            port: chosen,
            user: user.to_string(),
        })
    }

    pub fn is_address(&self) -> bool {
        Ipv4::is_valid(&self.host)
    }

    /// Any valid IPv4 that is not loopback (loopback only when the operator turned that on).
    pub fn allowed(address: &str, allow_loopback: bool, extra: &HashSet<String>) -> bool {
        if Ipv4::is_loopback(address) {
            return allow_loopback;
        }
        if extra.contains(address) {
            return true;
        }
        Ipv4::is_loopback_or_private(address)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_and_a_host_name_are_accepted() {
        let a = RemoteTarget::new("192.168.100.40", None, "kurnia").unwrap();
        assert_eq!((a.host.as_str(), a.port, a.user.as_str()), ("192.168.100.40", 22, "kurnia"));
        assert!(a.is_address());
        let b = RemoteTarget::new("  Office-Mini.local ", Some(2222), "_build").unwrap();
        assert_eq!((b.host.as_str(), b.port), ("office-mini.local", 2222));
        assert!(!b.is_address());
    }

    #[test]
    fn a_host_or_user_that_could_be_an_ssh_option_is_refused() {
        for host in ["-oProxyCommand=evil", "-v", "a b", "a;b", "a$(b)", "host name", "", "a/b", "a@b"] {
            assert_eq!(RemoteTarget::new(host, None, "kurnia"), Err(RemoteTargetError::BadHost), "{host}");
        }
        let long = "a".repeat(33);
        for user in ["-oProxyCommand=evil", "a b", "", "root;ls", "a@b", "1abc", long.as_str()] {
            assert_eq!(RemoteTarget::new("10.0.0.5", None, user), Err(RemoteTargetError::BadUser), "{user}");
        }
    }

    #[test]
    fn the_port_must_be_a_real_port() {
        for port in [0, -1, 65536, 100000] {
            assert_eq!(RemoteTarget::new("10.0.0.5", Some(port), "u"), Err(RemoteTargetError::BadPort));
        }
        assert_eq!(RemoteTarget::new("10.0.0.5", Some(65535), "u").unwrap().port, 65535);
    }

    #[test]
    fn only_private_addresses_are_allowed_by_default() {
        let none = HashSet::new();
        for a in ["192.168.100.40", "192.168.2.101", "10.0.0.5", "172.16.0.9"] {
            assert!(RemoteTarget::allowed(a, false, &none), "{a}");
        }
        for a in ["8.8.8.8", "202.51.196.202", "999.1.1.1"] {
            assert!(!RemoteTarget::allowed(a, false, &none), "{a}");
        }
        let mut extra = HashSet::new();
        extra.insert("202.51.196.202".to_string());
        assert!(RemoteTarget::allowed("202.51.196.202", false, &extra));
    }

    #[test]
    fn loopback_is_allowed_only_when_turned_on() {
        let none = HashSet::new();
        assert!(!RemoteTarget::allowed("127.0.0.1", false, &none));
        assert!(RemoteTarget::allowed("127.0.0.1", true, &none));
    }
}
