//! How an Agent on another computer reaches the parent: through the SSH connection the parent
//! itself opened (a reverse tunnel). On that computer the parent is `127.0.0.1:<port>`.

use crate::net::Ipv4;

pub struct ParentUrl;

const LOOPBACK: &str = "127.0.0.1";

impl ParentUrl {
    pub fn make(port: i64) -> String {
        format!("http://127.0.0.1:{port}")
    }

    /// Whether the target is the computer the parent runs on: by its loopback, or one of its own addresses.
    pub fn is_this_computer(target: &str, own_addresses: &[String]) -> bool {
        Ipv4::is_loopback(target) || own_addresses.iter().any(|a| a == target)
    }

    /// The port to open on that computer's loopback for the return path, or None when it is this one.
    pub fn reverse_port(listen_port: i64, target: &str, own_addresses: &[String]) -> Option<i64> {
        if Self::is_this_computer(target, own_addresses) {
            return None;
        }
        Some(listen_port)
    }

    /// The address an Agent's first call comes from, when known in advance.
    pub fn arrival_address(target: &str, own_addresses: &[String]) -> Option<String> {
        if Self::is_this_computer(target, own_addresses) {
            return Some(LOOPBACK.to_string());
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn own() -> Vec<String> {
        vec!["192.168.0.40".into(), "10.8.0.2".into()]
    }

    #[test]
    fn an_agent_always_finds_the_parent_on_its_own_loopback() {
        assert_eq!(ParentUrl::make(9102), "http://127.0.0.1:9102");
        assert_eq!(ParentUrl::make(9777), "http://127.0.0.1:9777");
    }

    #[test]
    fn a_computer_on_the_network_gets_the_return_path() {
        assert_eq!(ParentUrl::reverse_port(9102, "192.168.0.10", &[]), Some(9102));
        assert_eq!(ParentUrl::reverse_port(9102, "10.0.0.99", &[]), Some(9102));
    }

    #[test]
    fn this_computer_needs_no_return_path() {
        assert_eq!(ParentUrl::reverse_port(9102, "127.0.0.1", &[]), None);
        assert_eq!(ParentUrl::reverse_port(9102, "127.5.5.5", &[]), None);
    }

    #[test]
    fn this_computer_by_its_network_address_needs_no_return_path_either() {
        assert_eq!(ParentUrl::reverse_port(9102, "192.168.0.40", &own()), None);
        assert_eq!(ParentUrl::reverse_port(9102, "10.8.0.2", &own()), None);
        assert_eq!(ParentUrl::reverse_port(9102, "192.168.0.30", &own()), Some(9102));
    }

    #[test]
    fn an_agent_on_this_computer_calls_from_loopback_whatever_address_it_was_added_by() {
        assert_eq!(ParentUrl::arrival_address("192.168.0.40", &own()).as_deref(), Some("127.0.0.1"));
        assert_eq!(ParentUrl::arrival_address("127.0.0.1", &own()).as_deref(), Some("127.0.0.1"));
        assert_eq!(ParentUrl::arrival_address("192.168.0.30", &own()), None);
    }
}
