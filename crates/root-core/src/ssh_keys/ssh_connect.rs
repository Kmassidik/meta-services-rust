//! SSH jump-host validation and `ssh -J <jump> root@<address>` command builder (`SshConnect.swift`).

use regex::Regex;
use std::ops::RangeInclusive;
use std::sync::OnceLock;

const SSH_PORT: i64 = 22;
const PORT_RANGE: RangeInclusive<i64> = 1..=65535;
const MAX_ADDRESS_CHARACTERS: usize = 253;
const MIN_IPV6_COLONS: usize = 2;

fn jump_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"\A[A-Za-z0-9._-]+@[A-Za-z0-9.-]+(?::[0-9]{1,5})?\z").expect("jump regex")
    })
}

fn hostname_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"\A[A-Za-z0-9]([A-Za-z0-9.-]*[A-Za-z0-9])?\z").expect("hostname regex")
    })
}

fn ipv4_shape_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\A[0-9]{1,3}(\.[0-9]{1,3}){3}\z").expect("ipv4 shape regex"))
}

fn ipv6_shape_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\A[0-9A-Fa-f:]{2,45}\z").expect("ipv6 shape regex"))
}

fn user_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\A[A-Za-z0-9._-]+\z").expect("user regex"))
}

/// Pure rules for validating SSH jump addresses and building safe `ssh -J` commands.
pub struct SshConnect;

impl SshConnect {
    pub const MAX_JUMP_CHARACTERS: usize = 120;

    pub fn is_valid_jump(text: &str) -> bool {
        if text.chars().count() > Self::MAX_JUMP_CHARACTERS || !jump_regex().is_match(text) {
            return false;
        }
        let Some((_, port_str)) = text.rsplit_once(':') else {
            return true;
        };
        port_str
            .parse::<i64>()
            .ok()
            .is_some_and(|p| PORT_RANGE.contains(&p))
    }

    pub fn default_jump(user: &str, host: &str, port: i64) -> Option<String> {
        if !user_regex().is_match(user)
            || !hostname_regex().is_match(host)
            || !PORT_RANGE.contains(&port)
        {
            return None;
        }
        let jump = if port == SSH_PORT {
            format!("{user}@{host}")
        } else {
            format!("{user}@{host}:{port}")
        };
        Self::is_valid_jump(&jump).then_some(jump)
    }

    pub fn is_valid_vm_address(text: &str) -> bool {
        if text.chars().count() > MAX_ADDRESS_CHARACTERS {
            return false;
        }
        if ipv4_shape_regex().is_match(text) || hostname_regex().is_match(text) {
            return true;
        }
        ipv6_shape_regex().is_match(text)
            && text.chars().filter(|&c| c == ':').count() >= MIN_IPV6_COLONS
            && text.chars().any(|c| c != ':')
    }

    pub fn resolve_jump(
        setting: Option<&str>,
        office: Option<(&str, &str, i64)>,
    ) -> (Option<String>, bool) {
        if let Some(custom) = setting.filter(|s| Self::is_valid_jump(s)) {
            return (Some(custom.to_string()), false);
        }
        let Some((user, host, port)) = office else {
            return (None, false);
        };
        match Self::default_jump(user, host, port) {
            Some(jump) => (Some(jump), true),
            None => (None, false),
        }
    }

    pub fn command(jump: Option<&str>, vm_address: Option<&str>) -> Option<String> {
        let jump = jump.filter(|j| Self::is_valid_jump(j))?;
        let addr = vm_address.filter(|a| Self::is_valid_vm_address(a))?;
        Some(format!("ssh -J {jump} root@{addr}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_jump_valid_jumps_resolution_and_command() {
        assert_eq!(
            SshConnect::default_jump("lucacadalora", "192.168.1.20", 22).as_deref(),
            Some("lucacadalora@192.168.1.20")
        );
        assert_eq!(
            SshConnect::default_jump("kurnia", "studio.example.com", 2222).as_deref(),
            Some("kurnia@studio.example.com:2222")
        );
        assert_eq!(SshConnect::default_jump("a b", "192.168.1.20", 22), None);
        assert_eq!(SshConnect::default_jump("kurnia", "-oProxyCommand=x", 22), None);
        assert_eq!(SshConnect::default_jump("kurnia", "192.168.1.20", 0), None);

        for good in [
            "you@203.0.113.7",
            "you@studio.example.com:2222",
            "a.b-c_d@host-1.example",
            "me@10.0.0.1:65535",
        ] {
            assert!(SshConnect::is_valid_jump(good), "{good}");
        }
        let too_long = format!("{}@h", "a".repeat(119));
        for bad in [
            "",
            "host",
            "@host",
            "you@",
            "you@host:",
            "you@host:0",
            "you@host:65536",
            "you@ho st",
            "you@host;id",
            "-o x@host",
            too_long.as_str(),
        ] {
            assert!(!SshConnect::is_valid_jump(bad), "{bad}");
        }

        let office = Some(("kurnia", "192.168.1.20", 22));
        assert_eq!(
            SshConnect::resolve_jump(Some("you@h:2222"), office),
            (Some("you@h:2222".into()), false)
        );
        assert_eq!(
            SshConnect::resolve_jump(Some("bad value"), office),
            (Some("kurnia@192.168.1.20".into()), true)
        );
        assert_eq!(SshConnect::resolve_jump(None, None), (None, false));

        assert_eq!(
            SshConnect::command(Some("you@203.0.113.7"), Some("192.168.64.5")).as_deref(),
            Some("ssh -J you@203.0.113.7 root@192.168.64.5")
        );
        assert_eq!(
            SshConnect::command(Some("you@h"), Some("fd00::1234")).as_deref(),
            Some("ssh -J you@h root@fd00::1234")
        );
        for hostile in [
            "10.0.0.7; id",
            "10.0.0.7 -oProxyCommand=x",
            "$(id)",
            "-10.0.0.7",
            "",
            ":::",
            "1:2",
            "...",
        ] {
            assert_eq!(SshConnect::command(Some("you@h"), Some(hostile)), None, "{hostile}");
        }
    }
}
