//! Shared domain shapes, team limits, and time/crypto helpers for sandbox stores.

use chrono::{TimeZone, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub use super::records::{
    NewSandbox, SandboxEndReason, SandboxRecord, SandboxState, SandboxStoreError, TeamRecord,
};

/// Default fallback ISO-8601 timestamp when epoch is out of bounds.
const FALLBACK_ISO: &str = "1970-01-01T00:00:00Z";

/// Formats Unix epoch seconds as UTC ISO-8601 (`YYYY-MM-DDTHH:MM:SSZ`).
pub fn iso_utc(epoch_secs: i64) -> String {
    let chrono::LocalResult::Single(dt) = Utc.timestamp_opt(epoch_secs, 0) else {
        return FALLBACK_ISO.to_string();
    };
    dt.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// Computes lowercase hex SHA-256 of `input`.
pub fn sha256_hex(input: &[u8]) -> String {
    let digest = Sha256::digest(input);
    hex::encode(digest)
}

/// Constant-time byte comparison without early-aborting on prefix match.
pub fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for (a, b) in left.iter().zip(right.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

/// Runs `body` inside a `BEGIN IMMEDIATE ... COMMIT` transaction on `conn`, rolling back on error.
pub fn in_immediate_tx<T, E, F>(conn: &rusqlite::Connection, body: F) -> Result<T, E>
where
    E: From<rusqlite::Error>,
    F: FnOnce(&rusqlite::Connection) -> Result<T, E>,
{
    conn.execute_batch("BEGIN IMMEDIATE")?;
    match body(conn) {
        Ok(val) => {
            conn.execute_batch("COMMIT")?;
            Ok(val)
        }
        Err(err) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(err)
        }
    }
}

/// Dimensions of a sandbox requested or running.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxShape {
    pub vcpu: i64,
    pub ram_mb: i64,
    pub disk_mb: i64,
}

impl SandboxShape {
    pub const DEFAULT_VCPU: i64 = 2;
    pub const DEFAULT_RAM_MB: i64 = 512;
    pub const DEFAULT_DISK_MB: i64 = 10 * 1024;

    pub const fn new(vcpu: i64, ram_mb: i64, disk_mb: i64) -> Self {
        Self {
            vcpu,
            ram_mb,
            disk_mb,
        }
    }
}

impl Default for SandboxShape {
    fn default() -> Self {
        Self::new(
            Self::DEFAULT_VCPU,
            Self::DEFAULT_RAM_MB,
            Self::DEFAULT_DISK_MB,
        )
    }
}

/// Team quota limits (`TeamLimits.swift`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamLimits {
    pub max_running: i64,
    pub max_vcpu: i64,
    pub max_ram_mb: i64,
    pub max_sandboxes_per_hour: i64,
}

impl TeamLimits {
    pub const DEFAULT_MAX_RUNNING: i64 = 10;
    pub const DEFAULT_MAX_VCPU: i64 = 8;
    pub const DEFAULT_MAX_RAM_MB: i64 = 8 * 1024;
    pub const DEFAULT_MAX_SANDBOXES_PER_HOUR: i64 = 60;
    pub const HOURLY_WINDOW_SECONDS: i64 = 3_600;

    pub const fn new(
        max_running: i64,
        max_vcpu: i64,
        max_ram_mb: i64,
        max_sandboxes_per_hour: i64,
    ) -> Self {
        Self {
            max_running,
            max_vcpu,
            max_ram_mb,
            max_sandboxes_per_hour,
        }
    }

    pub const fn standard() -> Self {
        Self::new(
            Self::DEFAULT_MAX_RUNNING,
            Self::DEFAULT_MAX_VCPU,
            Self::DEFAULT_MAX_RAM_MB,
            Self::DEFAULT_MAX_SANDBOXES_PER_HOUR,
        )
    }
}

impl Default for TeamLimits {
    fn default() -> Self {
        Self::standard()
    }
}

/// Active resource usage of a team (`TeamUsage`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamUsage {
    pub running: i64,
    pub vcpu: i64,
    pub ram_mb: i64,
    pub created_last_hour: i64,
}

/// Distinct limit violated by a sandbox creation request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TeamLimitReason {
    TooManyRunning,
    TooMuchVcpu,
    TooMuchRam,
    TooManyPerHour,
}

impl TeamLimitReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TooManyRunning => "too_many_running",
            Self::TooMuchVcpu => "too_much_vcpu",
            Self::TooMuchRam => "too_much_ram",
            Self::TooManyPerHour => "too_many_per_hour",
        }
    }
}

/// Detailed refusal when a team exceeds its limits.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct TeamLimitRefusal {
    pub reason: TeamLimitReason,
    pub message: String,
    pub limit: i64,
    pub used: i64,
    pub needed: i64,
}

impl TeamLimitRefusal {
    /// Checks `limits` against `usage` for a new sandbox of `shape`.
    pub fn check(limits: TeamLimits, usage: TeamUsage, shape: SandboxShape) -> Option<Self> {
        if usage.running >= limits.max_running {
            return Some(Self {
                reason: TeamLimitReason::TooManyRunning,
                message: format!(
                    "This team already runs {} sandboxes at once, its limit.",
                    usage.running
                ),
                limit: limits.max_running,
                used: usage.running,
                needed: 1,
            });
        }
        if usage.vcpu + shape.vcpu > limits.max_vcpu {
            return Some(Self {
                reason: TeamLimitReason::TooMuchVcpu,
                message: format!(
                    "This team's running sandboxes already use {} of its {} vCPU.",
                    usage.vcpu, limits.max_vcpu
                ),
                limit: limits.max_vcpu,
                used: usage.vcpu,
                needed: shape.vcpu,
            });
        }
        if usage.ram_mb + shape.ram_mb > limits.max_ram_mb {
            return Some(Self {
                reason: TeamLimitReason::TooMuchRam,
                message: format!(
                    "This team's running sandboxes already use {} MB of its {} MB.",
                    usage.ram_mb, limits.max_ram_mb
                ),
                limit: limits.max_ram_mb,
                used: usage.ram_mb,
                needed: shape.ram_mb,
            });
        }
        if usage.created_last_hour >= limits.max_sandboxes_per_hour {
            return Some(Self {
                reason: TeamLimitReason::TooManyPerHour,
                message: format!(
                    "This team has made {} sandboxes in the last hour, its limit.",
                    usage.created_last_hour
                ),
                limit: limits.max_sandboxes_per_hour,
                used: usage.created_last_hour,
                needed: 1,
            });
        }
        None
    }
}
