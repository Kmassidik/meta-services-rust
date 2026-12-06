//! Enumerates non-loopback `IFF_UP` IPv4 interface addresses on this machine via `libc::getifaddrs`.

const SHIFT_24: u32 = 24;
const SHIFT_16: u32 = 16;
const SHIFT_8: u32 = 8;
const BYTE_MASK: u32 = 0xFF;

/// Every non-loopback `IFF_UP` IPv4 address assigned to this computer.
pub struct LocalAddresses;

impl LocalAddresses {
    #[cfg(unix)]
    pub fn all() -> Vec<String> {
        let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
        // SAFETY: `list` is a valid out-pointer initialized to null; freed via `freeifaddrs` before return.
        if unsafe { libc::getifaddrs(&mut list) } != 0 || list.is_null() {
            return Vec::new();
        }
        let mut addresses = Vec::new();
        let mut current = list;
        while !current.is_null() {
            // SAFETY: `current` points to a valid linked-list node allocated by `getifaddrs`.
            let entry = unsafe { &*current };
            if let Some(ip) = extract_ipv4(entry) {
                addresses.push(ip);
            }
            current = entry.ifa_next;
        }
        // SAFETY: `list` was allocated by `getifaddrs` above and is no longer dereferenced.
        unsafe {
            libc::freeifaddrs(list);
        }
        addresses
    }

    #[cfg(not(unix))]
    pub fn all() -> Vec<String> {
        Vec::new()
    }
}

#[cfg(unix)]
fn extract_ipv4(entry: &libc::ifaddrs) -> Option<String> {
    let flags = entry.ifa_flags as i32;
    if (flags & libc::IFF_UP) == 0 || (flags & libc::IFF_LOOPBACK) != 0 || entry.ifa_addr.is_null() {
        return None;
    }
    // SAFETY: `ifa_addr` was checked non-null; reading `sa_family` on `sockaddr` is valid.
    let family = unsafe { (*entry.ifa_addr).sa_family } as i32;
    if family != libc::AF_INET {
        return None;
    }
    // SAFETY: `sa_family == AF_INET` guarantees `ifa_addr` points to a `sockaddr_in`.
    let raw_addr = unsafe { (*(entry.ifa_addr as *const libc::sockaddr_in)).sin_addr.s_addr };
    let ip = u32::from_be(raw_addr);
    Some(format!(
        "{}.{}.{}.{}",
        (ip >> SHIFT_24) & BYTE_MASK,
        (ip >> SHIFT_16) & BYTE_MASK,
        (ip >> SHIFT_8) & BYTE_MASK,
        ip & BYTE_MASK
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::Ipv4;

    #[test]
    fn local_addresses_are_valid_non_loopback_ipv4() {
        let addrs = LocalAddresses::all();
        for addr in &addrs {
            assert!(Ipv4::is_valid(addr), "invalid ipv4: {addr}");
            assert!(!Ipv4::is_loopback(addr), "loopback leaked: {addr}");
        }
    }
}
