//! The private network of the hub-and-spoke: the parent is `.1`, each machine gets the next free
//! address. Default 10.99.0.0/24 (up to 253 machines).

use super::wire_guard_keys::WireGuardKeyPair;
use std::collections::HashSet;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WireGuardError {
    BadKey(String),
    NoFreeAddress,
    BadPort,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WireGuardNetwork {
    pub prefix: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WireGuardPeer {
    pub name: String,
    pub public_key: String,
    pub address: String,
}

impl WireGuardPeer {
    pub fn new(name: &str, public_key: &str, address: &str) -> Self {
        Self { name: name.into(), public_key: public_key.into(), address: address.into() }
    }
}

const HOST_ADDRESS: u32 = 1;
const FIRST_MACHINE: u32 = 2;
const LAST_MACHINE: u32 = 254;
const STANDARD_PREFIX: &str = "10.99.0";
const KEEPALIVE_SECONDS: u32 = 25;

impl WireGuardNetwork {
    pub const LISTEN_PORT: i64 = 51820;

    pub fn standard() -> Self {
        Self { prefix: STANDARD_PREFIX.into() }
    }

    pub fn host_address(&self) -> u32 {
        HOST_ADDRESS
    }

    pub fn hub_address(&self) -> String {
        format!("{}.{HOST_ADDRESS}", self.prefix)
    }

    /// The lowest address not in `taken` (full addresses such as "10.99.0.2").
    pub fn next_address(&self, taken: &HashSet<String>) -> Result<String, WireGuardError> {
        (FIRST_MACHINE..=LAST_MACHINE)
            .map(|n| format!("{}.{n}", self.prefix))
            .find(|a| !taken.contains(a))
            .ok_or(WireGuardError::NoFreeAddress)
    }

    /// The parent's config: its own key and port, and one [Peer] per machine that may only use its own address.
    pub fn hub_config(&self, private_key: &str, peers: &[WireGuardPeer]) -> Result<String, WireGuardError> {
        if WireGuardKeyPair::public_key_for_private(private_key).is_none() {
            return Err(WireGuardError::BadKey("the parent's private key".into()));
        }
        let mut lines: Vec<String> = vec![
            "[Interface]".into(),
            format!("PrivateKey = {private_key}"),
            format!("Address = {}/24", self.hub_address()),
            format!("ListenPort = {}", Self::LISTEN_PORT),
            String::new(),
        ];
        for peer in peers {
            if !WireGuardKeyPair::is_valid_public_key(&peer.public_key) {
                return Err(WireGuardError::BadKey(format!("the key of {}", peer.name)));
            }
            lines.extend([
                "[Peer]".to_string(),
                format!("# {}", peer.name),
                format!("PublicKey = {}", peer.public_key),
                format!("AllowedIPs = {}/32", peer.address),
                String::new(),
            ]);
        }
        Ok(lines.join("\n"))
    }

    /// A machine's config. It reaches only the parent's private address, and keeps the connection alive through NATs.
    pub fn machine_config(&self, private_key: &str, address: &str, hub_public_key: &str, hub_endpoint: &str, hub_port: Option<i64>) -> Result<String, WireGuardError> {
        if WireGuardKeyPair::public_key_for_private(private_key).is_none() {
            return Err(WireGuardError::BadKey("the machine's private key".into()));
        }
        if !WireGuardKeyPair::is_valid_public_key(hub_public_key) {
            return Err(WireGuardError::BadKey("the parent's public key".into()));
        }
        let port = hub_port.unwrap_or(Self::LISTEN_PORT);
        if !(1..=65535).contains(&port) {
            return Err(WireGuardError::BadPort);
        }
        let lines = [
            "[Interface]".to_string(),
            format!("PrivateKey = {private_key}"),
            format!("Address = {address}/32"),
            String::new(),
            "[Peer]".to_string(),
            format!("PublicKey = {hub_public_key}"),
            format!("Endpoint = {hub_endpoint}:{port}"),
            format!("AllowedIPs = {}/32", self.hub_address()),
            format!("PersistentKeepalive = {KEEPALIVE_SECONDS}"),
            String::new(),
        ];
        Ok(lines.join("\n"))
    }
}
