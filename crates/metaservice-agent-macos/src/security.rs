//! macOS SSH log tailing (`SshFileTailSource`), PF ban tracker (`PfBan`), and Bearer `AuthGuard`.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use chrono::{DateTime, Duration, Utc};
use regex::Regex;
use subtle::ConstantTimeEq;
use crate::models::{BanStatusResponse, SecurityEvent};

pub const CURSOR_PREFIX: &str = "m1.";
pub const PF_TABLE_NAME: &str = "metaservice_blocklist";
pub const PF_FAILURE_THRESHOLD: usize = 3;
pub const PF_FAILURE_WINDOW_SECS: i64 = 600;
pub const PF_BAN_DURATION_HOURS: i64 = 24;

pub const AUTH_MAX_FAILURES: usize = 10;
pub const AUTH_LOCKOUT_SECS: i64 = 60;

/// Tails `/var/log/sshd.log` using cursor `m1.<byte_offset>` and resets on log rotation.
#[derive(Debug, Clone)]
pub struct SshFileTailSource {
    path: PathBuf,
}

impl SshFileTailSource {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn parse_cursor(cursor: Option<&str>) -> u64 {
        let Some(raw) = cursor else {
            return 0;
        };
        let Some(rest) = raw.strip_prefix(CURSOR_PREFIX) else {
            return 0;
        };
        rest.parse::<u64>().unwrap_or(0)
    }

    pub fn format_cursor(offset: u64) -> String {
        format!("{CURSOR_PREFIX}{offset}")
    }

    pub fn read_since(&self, cursor: Option<&str>) -> Result<(String, Vec<SecurityEvent>), String> {
        let mut file = match File::open(&self.path) {
            Ok(f) => f,
            Err(_) => {
                if self.path == default_ssh_log_path() {
                    if let Ok(out) = std::process::Command::new("/usr/bin/log")
                        .args(["show", "--predicate", "process == \"sshd\"", "--last", "5m", "--style", "syslog"])
                        .output()
                    {
                        let text = String::from_utf8_lossy(&out.stdout);
                        let events = parse_sshd_lines(&text);
                        return Ok((Self::format_cursor(text.len() as u64), events));
                    }
                }
                return Ok((Self::format_cursor(0), Vec::new()));
            }
        };
        let file_len = file
            .metadata()
            .map_err(|e| format!("stat {}: {e}", self.path.display()))?
            .len();

        let requested = Self::parse_cursor(cursor);
        // Log rotation reset: if file shrank below cursor, start from 0.
        let start_offset = if requested > file_len { 0 } else { requested };

        file.seek(SeekFrom::Start(start_offset))
            .map_err(|e| format!("seek ssh log: {e}"))?;
        let mut buf = String::new();
        file.read_to_string(&mut buf)
            .map_err(|e| format!("read ssh log: {e}"))?;

        let events = parse_sshd_lines(&buf);
        let new_offset = start_offset + buf.len() as u64;
        Ok((Self::format_cursor(new_offset), events))
    }
}

pub fn parse_sshd_lines(content: &str) -> Vec<SecurityEvent> {
    let fail_re = Regex::new(
        r"Failed (?:password|publickey) for (?:invalid user )?(\S+) from ([0-9a-fA-F:.]+)",
    )
    .ok();
    let ok_re = Regex::new(
        r"Accepted (?:password|publickey) for (\S+) from ([0-9a-fA-F:.]+)",
    )
    .ok();

    let mut events = Vec::new();
    let now = Utc::now().to_rfc3339();

    for line in content.lines() {
        if let Some(re) = &fail_re {
            if let Some(caps) = re.captures(line) {
                events.push(SecurityEvent {
                    timestamp: now.clone(),
                    kind: "ssh_auth_failure".to_string(),
                    address: caps[2].to_string(),
                    user: Some(caps[1].to_string()),
                    detail: line.trim().to_string(),
                });
                continue;
            }
        }
        if let Some(re) = &ok_re {
            if let Some(caps) = re.captures(line) {
                events.push(SecurityEvent {
                    timestamp: now.clone(),
                    kind: "ssh_auth_success".to_string(),
                    address: caps[2].to_string(),
                    user: Some(caps[1].to_string()),
                    detail: line.trim().to_string(),
                });
            }
        }
    }
    events
}

/// Tracks SSH auth failures (3 failures in 600s -> 24h ban in `metaservice_blocklist`).
#[derive(Debug, Default)]
pub struct PfBan {
    failures: HashMap<String, Vec<DateTime<Utc>>>,
    bans: HashMap<String, DateTime<Utc>>,
}

impl PfBan {
    pub fn new() -> Self {
        Self::default()
    }

    /// Records a failure for `address` at `now`. Returns `true` if this triggered a new ban.
    pub fn record_failure(&mut self, address: &str, now: DateTime<Utc>) -> bool {
        let window_start = now - Duration::seconds(PF_FAILURE_WINDOW_SECS);
        let entry = self.failures.entry(address.to_string()).or_default();
        entry.retain(|t| *t >= window_start);
        entry.push(now);

        if entry.len() >= PF_FAILURE_THRESHOLD {
            let expires = now + Duration::hours(PF_BAN_DURATION_HOURS);
            self.bans.insert(address.to_string(), expires);
            return true;
        }
        false
    }

    pub fn ban_status(&self, address: &str, now: DateTime<Utc>) -> BanStatusResponse {
        let window_start = now - Duration::seconds(PF_FAILURE_WINDOW_SECS);
        let failure_count = self
            .failures
            .get(address)
            .map(|v| v.iter().filter(|t| **t >= window_start).count())
            .unwrap_or(0);

        let active_expiry = self
            .bans
            .get(address)
            .copied()
            .filter(|exp| *exp > now);

        BanStatusResponse {
            address: address.to_string(),
            banned: active_expiry.is_some(),
            expires_at: active_expiry.map(|t| t.to_rfc3339()),
            failure_count,
        }
    }

    pub fn pfctl_add_args(address: &str) -> Vec<String> {
        vec![
            "-t".to_string(),
            PF_TABLE_NAME.to_string(),
            "-T".to_string(),
            "add".to_string(),
            address.to_string(),
        ]
    }
}

/// Constant-time Bearer token verifier with 10 failures / 60s lockout.
#[derive(Debug)]
pub struct AuthGuard {
    expected_token: String,
    failures: Vec<DateTime<Utc>>,
    locked_until: Option<DateTime<Utc>>,
}

impl AuthGuard {
    pub fn new(expected_token: String) -> Self {
        Self {
            expected_token,
            failures: Vec::new(),
            locked_until: None,
        }
    }

    pub fn verify_bearer(&mut self, auth_header: Option<&str>, now: DateTime<Utc>) -> Result<(), AuthError> {
        if let Some(until) = self.locked_until {
            if now < until {
                return Err(AuthError::LockedOut);
            }
            self.locked_until = None;
        }

        let token = auth_header
            .and_then(|h| h.strip_prefix("Bearer "))
            .unwrap_or("");

        if constant_time_eq(token.as_bytes(), self.expected_token.as_bytes()) {
            return Ok(());
        }

        let cutoff = now - Duration::seconds(AUTH_LOCKOUT_SECS);
        self.failures.retain(|t| *t >= cutoff);
        self.failures.push(now);
        if self.failures.len() >= AUTH_MAX_FAILURES {
            self.locked_until = Some(now + Duration::seconds(AUTH_LOCKOUT_SECS));
            return Err(AuthError::LockedOut);
        }
        Err(AuthError::Unauthorized)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthError {
    Unauthorized,
    LockedOut,
}

pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    bool::from(a.ct_eq(b))
}

pub fn default_ssh_log_path() -> PathBuf {
    Path::new("/var/log/sshd.log").to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::NamedTempFile;
    use std::io::Write;

    #[test]
    fn ssh_tail_tracks_cursor_and_resets_on_rotation() {
        let mut f = NamedTempFile::new().expect("temp log");
        writeln!(f, "Dec 6 10:00:00 host sshd[1]: Failed password for root from 10.0.0.5 port 22").unwrap();
        let src = SshFileTailSource::new(f.path().to_path_buf());

        let (c1, ev1) = src.read_since(None).expect("read 1");
        assert!(c1.starts_with("m1."));
        assert_eq!(ev1.len(), 1);
        assert_eq!(ev1[0].address, "10.0.0.5");

        let (c2, ev2) = src.read_since(Some(&c1)).expect("read 2");
        assert_eq!(c1, c2);
        assert!(ev2.is_empty());

        // Simulate log rotation (truncate to shorter content)
        std::fs::write(f.path(), "Failed password for admin from 10.0.0.9 port 22\n").unwrap();
        let (c3, ev3) = src.read_since(Some(&c2)).expect("read rotated");
        assert_ne!(c3, c2);
        assert_eq!(ev3.len(), 1);
        assert_eq!(ev3[0].address, "10.0.0.9");
    }

    #[test]
    fn pf_ban_triggers_after_three_failures_in_window() {
        let mut pf = PfBan::new();
        let t0 = Utc::now();
        assert!(!pf.record_failure("1.2.3.4", t0));
        assert!(!pf.record_failure("1.2.3.4", t0 + Duration::seconds(10)));
        assert!(pf.record_failure("1.2.3.4", t0 + Duration::seconds(20)));

        let status = pf.ban_status("1.2.3.4", t0 + Duration::seconds(30));
        assert!(status.banned);
        assert_eq!(status.failure_count, 3);
        assert!(status.expires_at.is_some());
    }

    #[test]
    fn auth_guard_locks_out_after_ten_failures() {
        let mut guard = AuthGuard::new("secret-token".to_string());
        let t0 = Utc::now();
        for _ in 0..9 {
            assert_eq!(guard.verify_bearer(Some("Bearer wrong"), t0), Err(AuthError::Unauthorized));
        }
        assert_eq!(guard.verify_bearer(Some("Bearer wrong"), t0), Err(AuthError::LockedOut));
        assert_eq!(guard.verify_bearer(Some("Bearer secret-token"), t0), Err(AuthError::LockedOut));
        assert_eq!(guard.verify_bearer(Some("Bearer secret-token"), t0 + Duration::seconds(61)), Ok(()));
    }
}
