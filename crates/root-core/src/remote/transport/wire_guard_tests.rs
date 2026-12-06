use super::transport::TransportState;
use super::wire_guard_handshake::WireGuardHandshake;
use super::wire_guard_keys::WireGuardKeyPair;
use super::wire_guard_network::{WireGuardError, WireGuardNetwork, WireGuardPeer};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use std::collections::HashSet;

#[test]
fn keys_are_base64_of_thirty_two_bytes_and_match() {
    let pair = WireGuardKeyPair::generate();
    assert_eq!(pair.private_key.len(), 44);
    assert!(WireGuardKeyPair::is_valid_public_key(&pair.public_key));
    assert_eq!(WireGuardKeyPair::public_key_for_private(&pair.private_key).as_deref(), Some(pair.public_key.as_str()));
    assert_ne!(WireGuardKeyPair::generate().private_key, pair.private_key);
    assert_eq!(WireGuardKeyPair::public_key_for_private("not a key"), None);
}

#[test]
fn known_key_from_the_rfc_7748_test_vectors() {
    let private = STANDARD.encode(hex::decode("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a").unwrap());
    let public = STANDARD.encode(hex::decode("8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a").unwrap());
    assert_eq!(WireGuardKeyPair::public_key_for_private(&private), Some(public));
}

#[test]
fn addresses_are_handed_out_in_order_and_never_twice() {
    let network = WireGuardNetwork::standard();
    assert_eq!(network.next_address(&HashSet::new()).unwrap(), "10.99.0.2");
    let some: HashSet<String> = ["10.99.0.2", "10.99.0.4"].iter().map(|s| s.to_string()).collect();
    assert_eq!(network.next_address(&some).unwrap(), "10.99.0.3");
    let all: HashSet<String> = (2..=254).map(|n| format!("10.99.0.{n}")).collect();
    assert_eq!(network.next_address(&all), Err(WireGuardError::NoFreeAddress));
}

#[test]
fn the_hub_only_allows_each_machine_its_own_address() {
    let hub = WireGuardKeyPair::generate();
    let one = WireGuardKeyPair::generate();
    let peers = [WireGuardPeer::new("office-mini", &one.public_key, "10.99.0.2")];
    let text = WireGuardNetwork::standard().hub_config(&hub.private_key, &peers).unwrap();
    assert!(text.contains("AllowedIPs = 10.99.0.2/32"));
    assert!(text.contains("ListenPort = 51820"));
    let bad = [WireGuardPeer::new("bad", "x", "10.99.0.3")];
    assert!(WireGuardNetwork::standard().hub_config(&hub.private_key, &bad).is_err());
}

#[test]
fn a_machine_reaches_only_the_parent() {
    let hub = WireGuardKeyPair::generate();
    let machine = WireGuardKeyPair::generate();
    let text = WireGuardNetwork::standard().machine_config(&machine.private_key, "10.99.0.2", &hub.public_key, "192.168.100.40", None).unwrap();
    assert!(text.contains("AllowedIPs = 10.99.0.1/32"));
    assert!(text.contains("Endpoint = 192.168.100.40:51820"));
    assert!(text.contains("PersistentKeepalive = 25"));
    assert!(!text.contains("0.0.0.0/0"), "never routes the machine's other traffic through the parent");
}

#[test]
fn connected_comes_from_the_last_handshake() {
    let now = 1_000_000.0;
    let handshakes = WireGuardHandshake::parse("AAAA\t999900\nBBBB\t0\nCCCC\t999000\n");
    assert_eq!(WireGuardHandshake::state("AAAA", &handshakes, now), TransportState::Connected { since: 999_900.0 });
    assert_eq!(WireGuardHandshake::state("BBBB", &handshakes, now), TransportState::Offline { reason: "no handshake yet".into() });
    assert_eq!(WireGuardHandshake::state("CCCC", &handshakes, now), TransportState::Offline { reason: "last handshake too old".into() });
    assert!(WireGuardHandshake::parse("garbage\n\n").is_empty());
}
