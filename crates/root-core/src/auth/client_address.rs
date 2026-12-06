//! Client IP resolution behind Cloudflare Tunnel (`CF-Connecting-IP`).

use crate::auth::OperatorGate;
use crate::net::Ipv4;

const MAX_IPV6_LEN: usize = 45;
const MAX_IPV6_GROUPS: usize = 8;
const MAX_HEX_GROUP_LEN: usize = 4;
const MIN_HEX_GROUP_LEN: usize = 1;
const IPV4_TAIL_GROUPS: usize = 2;

/// Resolves the true visitor IP for rate-limiting and audit logging.
pub struct ClientAddress;

impl ClientAddress {
    pub const HEADER: &'static str = "CF-Connecting-IP";

    pub fn resolve(peer: &str, forwarded: Option<&str>, trust_forwarded: bool) -> String {
        if !trust_forwarded || !OperatorGate::is_loopback(peer) {
            return peer.to_string();
        }
        let Some(candidate) = forwarded else {
            return peer.to_string();
        };
        if !Self::is_address(candidate) {
            return peer.to_string();
        }
        candidate.to_string()
    }

    pub fn is_address(text: &str) -> bool {
        Ipv4::is_valid(text) || Self::is_ipv6(text)
    }

    pub fn is_ipv6(text: &str) -> bool {
        if text.len() > MAX_IPV6_LEN || !text.contains(':') {
            return false;
        }
        if !text.chars().all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.') {
            return false;
        }
        let sides: Vec<&str> = text.split("::").collect();
        if sides.len() > 2 {
            return false;
        }
        let groups: Vec<&str> = sides
            .iter()
            .flat_map(|side| split_ipv6_side(side))
            .collect();
        let Some(count) = group_count(&groups) else {
            return false;
        };
        if sides.len() == 2 {
            count < MAX_IPV6_GROUPS
        } else {
            count == MAX_IPV6_GROUPS
        }
    }
}

fn split_ipv6_side(side: &str) -> Vec<&str> {
    if side.is_empty() {
        return Vec::new();
    }
    side.split(':').collect()
}

fn group_count(groups: &[&str]) -> Option<usize> {
    let mut count = 0;
    for (index, group) in groups.iter().enumerate() {
        let is_tail = index + 1 == groups.len() && group.contains('.');
        let step = validate_ipv6_group(group, is_tail)?;
        count += step;
    }
    Some(count)
}

fn validate_ipv6_group(group: &str, is_tail: bool) -> Option<usize> {
    if is_tail {
        return Ipv4::is_valid(group).then_some(IPV4_TAIL_GROUPS);
    }
    let valid_hex = (MIN_HEX_GROUP_LEN..=MAX_HEX_GROUP_LEN).contains(&group.len())
        && group.chars().all(|c| c.is_ascii_hexdigit());
    valid_hex.then_some(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connector_address_used_only_from_loopback_when_public() {
        assert_eq!(ClientAddress::resolve("127.0.0.1", Some("203.0.113.9"), true), "203.0.113.9");
        assert_eq!(ClientAddress::resolve("::1", Some("203.0.113.9"), true), "203.0.113.9");
        assert_eq!(ClientAddress::resolve("127.0.0.1", Some("2001:db8::1"), true), "2001:db8::1");
    }

    #[test]
    fn non_loopback_keeps_own_address() {
        assert_eq!(ClientAddress::resolve("192.168.1.20", Some("203.0.113.9"), true), "192.168.1.20");
        assert_eq!(ClientAddress::resolve("203.0.113.50", Some("10.0.0.1"), true), "203.0.113.50");
    }

    #[test]
    fn private_site_never_trusts_header() {
        assert_eq!(ClientAddress::resolve("127.0.0.1", Some("203.0.113.9"), false), "127.0.0.1");
    }

    #[test]
    fn junk_in_header_is_ignored() {
        let long_a = "a".repeat(300);
        let junk = [
            "",
            "not an address",
            "1.2.3",
            "203.0.113.9, 10.0.0.1",
            "203.0.113.9\r\nX: y",
            "<script>",
            long_a.as_str(),
            ":",
            "::::",
        ];
        for text in junk {
            assert_eq!(ClientAddress::resolve("127.0.0.1", Some(text), true), "127.0.0.1", "{text}");
        }
        assert_eq!(ClientAddress::resolve("127.0.0.1", None, true), "127.0.0.1");
    }

    #[test]
    fn ipv6_addresses_are_parsed_not_guessed() {
        for good in [
            "2001:db8::1",
            "::1",
            "fe80::1ff:fe23:4567:890a",
            "2001:db8:0:0:0:0:0:1",
            "::ffff:203.0.113.9",
            "2001:DB8::ABCD",
        ] {
            assert!(ClientAddress::is_address(good), "{good}");
        }
        for bad in [
            "::::",
            "1:2:3:4:5:6:7:8:9",
            "1::2::3",
            "12345::1",
            "g::1",
            "1:2:3:4:5:6:7",
            ":1:2:3:4:5:6:7",
            "1:2:3:4:5:6:7:",
            "::ffff:999.1.1.1",
            "1:::2",
        ] {
            assert!(!ClientAddress::is_address(bad), "{bad}");
        }
    }
}
