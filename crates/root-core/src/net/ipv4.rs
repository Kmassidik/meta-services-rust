//! Strict dotted-quad IPv4 parser and RFC1918/loopback classifiers.

const OCTET_COUNT: usize = 4;
const MAX_OCTET_DIGITS: usize = 3;
const MAX_OCTET_VALUE: u32 = 255;
const LOOPBACK_FIRST: u32 = 127;
const PRIVATE_10_FIRST: u32 = 10;
const PRIVATE_172_FIRST: u32 = 172;
const PRIVATE_172_SECOND_MIN: u32 = 16;
const PRIVATE_172_SECOND_MAX: u32 = 31;
const PRIVATE_192_FIRST: u32 = 192;
const PRIVATE_192_SECOND: u32 = 168;
const BITS_PER_OCTET: u32 = 8;
const FIRST_OCTET_SHIFT: u32 = 24;
const SECOND_OCTET_SHIFT: u32 = 16;
const OCTET_MASK: u32 = 0xFF;

/// IPv4 text helpers shared by address validation and target checks.
pub struct Ipv4;

/// Alias matching the Swift `IPv4` type name.
pub type IPv4 = Ipv4;

impl Ipv4 {
    pub fn is_valid(text: &str) -> bool {
        Self::address(text).is_some()
    }

    pub fn is_loopback_or_private(text: &str) -> bool {
        let Some(value) = Self::address(text) else {
            return false;
        };
        let first = value >> FIRST_OCTET_SHIFT;
        let second = (value >> SECOND_OCTET_SHIFT) & OCTET_MASK;
        first == LOOPBACK_FIRST
            || first == PRIVATE_10_FIRST
            || (first == PRIVATE_172_FIRST
                && (PRIVATE_172_SECOND_MIN..=PRIVATE_172_SECOND_MAX).contains(&second))
            || (first == PRIVATE_192_FIRST && second == PRIVATE_192_SECOND)
    }

    pub fn is_loopback(text: &str) -> bool {
        Self::address(text).map_or(false, |v| (v >> FIRST_OCTET_SHIFT) == LOOPBACK_FIRST)
    }

    pub fn address(text: &str) -> Option<u32> {
        let parts: Vec<&str> = text.split('.').collect();
        if parts.len() != OCTET_COUNT {
            return None;
        }
        let mut value: u32 = 0;
        for part in parts {
            let octet = parse_octet(part)?;
            value = (value << BITS_PER_OCTET) | octet;
        }
        Some(value)
    }
}

fn parse_octet(part: &str) -> Option<u32> {
    if part.is_empty() || part.len() > MAX_OCTET_DIGITS || !part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let octet = part.parse::<u32>().ok()?;
    (octet <= MAX_OCTET_VALUE).then_some(octet)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_and_private_addresses_only() {
        for good in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.9",
            "172.31.255.255",
            "192.168.100.1",
        ] {
            assert!(Ipv4::is_loopback_or_private(good), "{good}");
        }
        for bad in [
            "8.8.8.8",
            "172.32.0.1",
            "192.169.1.1",
            "169.254.169.254",
            "0.0.0.0",
            "",
            "localhost",
            "10.0.0",
            "10.0.0.256",
            "1.1.1.1 ",
        ] {
            assert!(!Ipv4::is_loopback_or_private(bad), "{bad}");
        }
    }

    #[test]
    fn address_packs_four_octets_and_checks_loopback() {
        assert_eq!(Ipv4::address("127.0.0.1"), Some(0x7f00_0001));
        assert!(Ipv4::is_loopback("127.255.0.1"));
        assert!(!Ipv4::is_loopback("10.0.0.1"));
        assert!(!Ipv4::is_loopback("not-ip"));
    }
}
