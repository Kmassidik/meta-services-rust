//! Transport (WireGuard).

pub mod transport;
pub mod wire_guard_handshake;
pub mod wire_guard_keys;
pub mod wire_guard_network;

#[cfg(test)]
mod wire_guard_tests;
