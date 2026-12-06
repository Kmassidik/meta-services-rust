//! Loopback and DNS-rebinding (`Host` header) guards for the local operator listener.

use crate::auth::origin::parse_url_origin_parts;
use crate::net::Ipv4;

/// Protects the unauthenticated local operator listener against remote access and DNS rebinding.
pub struct OperatorGate;

impl OperatorGate {
    pub fn is_loopback(host: &str) -> bool {
        host == "localhost"
            || host == "::1"
            || host == "127.0.0.1"
            || (host.starts_with("127.") && Ipv4::is_valid(host))
    }

    pub fn host_matches(header: Option<&str>, public_url: &str) -> bool {
        let Some(header) = header else {
            return false;
        };
        let Some((_scheme, host, port)) = parse_url_origin_parts(public_url) else {
            return false;
        };
        let expected = match port {
            Some(p) => format!("{host}:{p}"),
            None => host,
        };
        header.to_ascii_lowercase() == expected
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_addresses_stay_on_this_machine() {
        for good in ["127.0.0.1", "127.1.2.3", "localhost", "::1"] {
            assert!(OperatorGate::is_loopback(good), "{good}");
        }
        for bad in [
            "0.0.0.0",
            "192.168.100.40",
            "10.0.0.1",
            "8.8.8.8",
            "",
            "127.0.0",
            "127.0.0.1.evil.com",
            "example.com",
            "::",
        ] {
            assert!(!OperatorGate::is_loopback(bad), "{bad}");
        }
    }

    #[test]
    fn host_header_must_be_public_host_exactly() {
        let url = "http://localhost:9100";
        assert!(OperatorGate::host_matches(Some("localhost:9100"), url));
        assert!(OperatorGate::host_matches(Some("LOCALHOST:9100"), url));
        let bad = [
            None,
            Some(""),
            Some("evil.example"),
            Some("evil.example:9100"),
            Some("localhost"),
            Some("localhost:9101"),
            Some("localhost:9100.evil.com"),
            Some("127.0.0.1:9100"),
            Some("localhost:9100 "),
        ];
        for candidate in bad {
            assert!(!OperatorGate::host_matches(candidate, url), "{candidate:?}");
        }
        assert!(OperatorGate::host_matches(
            Some("panel.example.com"),
            "https://panel.example.com"
        ));
        assert!(!OperatorGate::host_matches(
            Some("panel.example.com:443"),
            "https://panel.example.com"
        ));
    }
}
