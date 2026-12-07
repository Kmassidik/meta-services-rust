//! Shared domain models, scopes, quotas, tokens, and helpers for MCP SQLite stores.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{TimeZone, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

/// Fallback UTC string if epoch conversion fails.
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

/// Runs `body` inside `BEGIN IMMEDIATE ... COMMIT`, rolling back on error.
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

/// Canonical MCP token scopes (`McpScope.swift`), ordered identically to Swift `allCases`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpScope {
    Read,
    Create,
    Destroy,
    Gpu,
    Shared,
}

impl McpScope {
    pub const ALL: [Self; 5] = [
        Self::Read,
        Self::Create,
        Self::Destroy,
        Self::Gpu,
        Self::Shared,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Create => "create",
            Self::Destroy => "destroy",
            Self::Gpu => "gpu",
            Self::Shared => "shared",
        }
    }

    pub fn parse_one(raw: &str) -> Option<Self> {
        match raw {
            "read" => Some(Self::Read),
            "create" => Some(Self::Create),
            "destroy" => Some(Self::Destroy),
            "gpu" => Some(Self::Gpu),
            "shared" => Some(Self::Shared),
            _ => None,
        }
    }

    /// Default scopes for a newly created token (`read`, `create`).
    pub fn defaults() -> BTreeSet<Self> {
        BTreeSet::from([Self::Read, Self::Create])
    }

    /// Encodes a set of scopes as a JSON array in canonical `ALL` order.
    pub fn encode_json(scopes: &BTreeSet<Self>) -> String {
        let names: Vec<&'static str> = Self::ALL
            .iter()
            .copied()
            .filter(|s| scopes.contains(s))
            .map(Self::as_str)
            .collect();
        serde_json::to_string(&names).unwrap_or_else(|_| "[]".to_string())
    }

    /// Decodes stored `scopes_json`, ignoring unknown names gracefully.
    pub fn decode_json(text: &str) -> BTreeSet<Self> {
        let Ok(names) = serde_json::from_str::<Vec<String>>(text) else {
            return BTreeSet::new();
        };
        names
            .iter()
            .filter_map(|n| Self::parse_one(n))
            .collect()
    }
}

/// Per-person MCP VM quotas (`McpQuotas.swift`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct McpQuotas {
    pub max_vms: i64,
    pub max_vcpu: i64,
    pub max_ram_mb: i64,
    pub max_disk_gb: i64,
    pub creates_per_day: i64,
    pub gpu_memory_gb: i64,
}

impl McpQuotas {
    pub const DEFAULT_MAX_VMS: i64 = 3;
    pub const DEFAULT_MAX_VCPU: i64 = 8;
    pub const DEFAULT_MAX_RAM_MB: i64 = 16_384;
    pub const DEFAULT_MAX_DISK_GB: i64 = 200;
    pub const DEFAULT_CREATES_PER_DAY: i64 = 10;
    pub const DEFAULT_GPU_MEMORY_GB: i64 = 8;

    pub const fn defaults() -> Self {
        Self {
            max_vms: Self::DEFAULT_MAX_VMS,
            max_vcpu: Self::DEFAULT_MAX_VCPU,
            max_ram_mb: Self::DEFAULT_MAX_RAM_MB,
            max_disk_gb: Self::DEFAULT_MAX_DISK_GB,
            creates_per_day: Self::DEFAULT_CREATES_PER_DAY,
            gpu_memory_gb: Self::DEFAULT_GPU_MEMORY_GB,
        }
    }

    /// Encodes quotas with sorted keys matching Swift `JSONSerialization(.sortedKeys)`.
    pub fn encode_json(&self) -> String {
        let mut map = serde_json::Map::new();
        map.insert("creates_per_day".into(), serde_json::Value::from(self.creates_per_day));
        map.insert("gpu_memory_gb".into(), serde_json::Value::from(self.gpu_memory_gb));
        map.insert("max_disk_gb".into(), serde_json::Value::from(self.max_disk_gb));
        map.insert("max_ram_mb".into(), serde_json::Value::from(self.max_ram_mb));
        map.insert("max_vcpu".into(), serde_json::Value::from(self.max_vcpu));
        map.insert("max_vms".into(), serde_json::Value::from(self.max_vms));
        serde_json::Value::Object(map).to_string()
    }

    /// Reads stored `quotas_json`, falling back to defaults for any missing or damaged field.
    pub fn decode_stored(text: &str) -> Self {
        let Ok(serde_json::Value::Object(map)) = serde_json::from_str::<serde_json::Value>(text)
        else {
            return Self::defaults();
        };
        let int_or = |key: &str, fallback: i64| -> i64 {
            map.get(key).and_then(serde_json::Value::as_i64).unwrap_or(fallback)
        };
        Self {
            max_vms: int_or("max_vms", Self::DEFAULT_MAX_VMS),
            max_vcpu: int_or("max_vcpu", Self::DEFAULT_MAX_VCPU),
            max_ram_mb: int_or("max_ram_mb", Self::DEFAULT_MAX_RAM_MB),
            max_disk_gb: int_or("max_disk_gb", Self::DEFAULT_MAX_DISK_GB),
            creates_per_day: int_or("creates_per_day", Self::DEFAULT_CREATES_PER_DAY),
            gpu_memory_gb: int_or("gpu_memory_gb", Self::DEFAULT_GPU_MEMORY_GB),
        }
    }
}

impl Default for McpQuotas {
    fn default() -> Self {
        Self::defaults()
    }
}

/// Active VM usage and 24-hour creation count for a person (`McpUsage`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct McpUsage {
    pub alive_vms: i64,
    pub vcpu: i64,
    pub ram_mb: i64,
    pub disk_gb: i64,
    pub creates_last_day: i64,
}

/// Requested VM dimensions (`McpWish`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpWish {
    pub vcpu: i64,
    pub ram_mb: i64,
    pub disk_gb: i64,
    pub gpu_memory_gb: Option<i64>,
}

impl McpWish {
    pub const fn new(vcpu: i64, ram_mb: i64, disk_gb: i64, gpu_memory_gb: Option<i64>) -> Self {
        Self {
            vcpu,
            ram_mb,
            disk_gb,
            gpu_memory_gb,
        }
    }
}

/// Pure `msk_` token rules (`McpToken.swift`): `msk_` + 43 base64url chars, SHA-256 of full token, 8-char display prefix.
pub struct McpTokenRules;

impl McpTokenRules {
    pub const MARKER: &'static str = "msk_";
    pub const SECRET_CHARS: usize = 43;
    pub const DISPLAY_PREFIX_CHARS: usize = 8;
    pub const SECRET_BYTES: usize = 32;

    /// Generates a fresh `msk_<43>` token.
    pub fn make() -> String {
        let bytes = ms_core::tokens::random_bytes(Self::SECRET_BYTES);
        format!("{}{}", Self::MARKER, URL_SAFE_NO_PAD.encode(&bytes))
    }

    /// True when `text` is `msk_` followed by 43 URL-safe base64 characters (`A-Za-z0-9_-`).
    pub fn is_well_formed(text: &str) -> bool {
        let Some(body) = text.strip_prefix(Self::MARKER) else {
            return false;
        };
        if body.len() != Self::SECRET_CHARS {
            return false;
        }
        body.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    }

    /// First 8 characters after `msk_` (shown in the panel token table).
    pub fn display_prefix(token: &str) -> String {
        let body = token.strip_prefix(Self::MARKER).unwrap_or(token);
        body.chars().take(Self::DISPLAY_PREFIX_CHARS).collect()
    }

    /// Lowercase SHA-256 hex of the full token string (`Tokens.sha256Hex(token)`).
    pub fn hash(token: &str) -> String {
        sha256_hex(token.as_bytes())
    }
}

/// Error type for MCP store operations.
#[derive(Debug, thiserror::Error)]
pub enum McpStoreError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("person name is already taken")]
    NameTaken,
    #[error("person not found")]
    NotFound,
    #[error("invalid JSON data: {0}")]
    InvalidJson(String),
}
