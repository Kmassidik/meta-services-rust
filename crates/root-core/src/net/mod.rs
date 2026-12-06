//! Network address parsing and local interface enumeration.

pub mod ipv4;
pub mod local_addresses;

pub use ipv4::{IPv4, Ipv4};
pub use local_addresses::LocalAddresses;
