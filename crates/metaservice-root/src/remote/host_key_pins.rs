//! Trusted SSH host keys (`known_hosts`, mode `0600`) and IPv4 host resolution.
//! A key is added only after the operator confirmed its fingerprint, and an existing
//! key for the same host is never replaced: a mismatch is a refusal.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::net::{IpAddr, ToSocketAddrs};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

const DIR_MODE: u32 = 0o700;
const FILE_MODE: u32 = 0o600;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinStatus {
    New,
    Same,
    Changed,
}

#[derive(Debug, Clone)]
pub struct HostKeyPins {
    path: PathBuf,
}

impl HostKeyPins {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn path_str(&self) -> String {
        self.path.to_string_lossy().into_owned()
    }

    pub fn spec(line: &str) -> Option<&str> {
        line.split_whitespace().next()
    }

    pub fn status(&self, line: &str) -> PinStatus {
        let Some(spec) = Self::spec(line) else {
            return PinStatus::Changed;
        };
        let pinned: Vec<String> = self
            .lines()
            .into_iter()
            .filter(|entry| Self::spec(entry) == Some(spec))
            .collect();
        if pinned.is_empty() {
            return PinStatus::New;
        }
        if pinned.iter().any(|entry| entry == line) {
            PinStatus::Same
        } else {
            PinStatus::Changed
        }
    }

    pub fn pin(&self, line: &str) -> std::io::Result<()> {
        if let Some(parent) = self.path.parent().filter(|p| !p.as_os_str().is_empty()) {
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true).mode(DIR_MODE);
            builder.create(parent)?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(FILE_MODE)
            .open(&self.path)?;
        fs::set_permissions(&self.path, fs::Permissions::from_mode(FILE_MODE))?;
        writeln!(file, "{line}")?;
        Ok(())
    }

    /// Removes all pins for `spec` so the address can be re-added later.
    pub fn forget(&self, spec: &str) -> std::io::Result<()> {
        if !self.path.exists() {
            return Ok(());
        }
        let kept: Vec<String> = self
            .lines()
            .into_iter()
            .filter(|entry| Self::spec(entry) != Some(spec))
            .collect();
        let mut content = String::new();
        for entry in kept {
            content.push_str(&entry);
            content.push('\n');
        }
        let tmp = self.path.with_extension("tmp");
        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(FILE_MODE)
            .open(&tmp)?;
        file.write_all(content.as_bytes())?;
        file.sync_all()?;
        fs::rename(&tmp, &self.path)?;
        Ok(())
    }

    fn lines(&self) -> Vec<String> {
        let Ok(text) = fs::read_to_string(&self.path) else {
            return Vec::new();
        };
        text.lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_owned)
            .collect()
    }
}

/// Resolves a host name or IPv4 literal to an IPv4 address string.
pub fn resolve_ipv4(host: &str) -> Option<String> {
    if let Ok(ip) = host.parse::<std::net::Ipv4Addr>() {
        return Some(ip.to_string());
    }
    let addrs = (host, 0u16).to_socket_addrs().ok()?;
    for addr in addrs {
        if let IpAddr::V4(v4) = addr.ip() {
            return Some(v4.to_string());
        }
    }
    None
}
