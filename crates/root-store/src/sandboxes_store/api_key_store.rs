//! `ApiKeyStore`: sandbox API keys (`msb_<8>_<43 base64url>`), SHA-256 secret hash, authentication, and revocation.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use parking_lot::Mutex;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use std::sync::Arc;

use super::models::{constant_time_eq, in_immediate_tx, iso_utc, sha256_hex, SandboxStoreError};

/// Fixed marker starting every sandbox API key (`ApiKeyRules.marker`).
pub const API_KEY_MARKER: &str = "msb";

/// Length of the random display prefix body (`ab12cd34`).
pub const API_KEY_PREFIX_CHARS: usize = 8;

/// Length of the 32-byte unpadded base64url secret (`43` chars).
pub const API_KEY_SECRET_CHARS: usize = 43;

/// Number of random bytes in a secret (`32`).
pub const API_KEY_SECRET_BYTES: usize = 32;

/// Total length of a full `msb_<8>_<43>` key (`56` chars).
pub const API_KEY_TOTAL_CHARS: usize = 3 + 1 + API_KEY_PREFIX_CHARS + 1 + API_KEY_SECRET_CHARS;

/// Error code for an unknown or malformed API key.
pub const UNKNOWN_KEY_CODE: &str = "invalid_key";

/// Error code for a revoked API key.
pub const REVOKED_KEY_CODE: &str = "revoked_key";

const PREFIX_ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";

/// Parsed components of a presented `msb_<8>_<43>` API key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiKeyParts {
    /// Display prefix including marker (`msb_ab12cd34`).
    pub prefix: String,
    /// 43-character base64url secret (never stored in SQLite).
    pub secret: String,
}

/// Newly issued API key: full text (shown once), display prefix, and SHA-256 hex of the 43-char secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssuedApiKey {
    pub key: String,
    pub prefix: String,
    pub secret_hash: String,
}

/// Pure rules for generating, parsing, and hashing `msb_` API keys (`ApiKeyRules.swift`).
pub struct ApiKeyRules;

impl ApiKeyRules {
    /// Generates a fresh random `msb_<8>_<43>` key using `ms_core::tokens::random_bytes`.
    pub fn issue() -> IssuedApiKey {
        let secret_bytes = ms_core::tokens::random_bytes(API_KEY_SECRET_BYTES);
        let secret = URL_SAFE_NO_PAD.encode(&secret_bytes);
        Self::issue_with_secret(&secret)
    }

    /// Generates a key with a caller-supplied 43-char secret (useful for deterministic tests).
    pub fn issue_with_secret(secret: &str) -> IssuedApiKey {
        let prefix = Self::random_prefix();
        let key = Self::text(&prefix, secret);
        let secret_hash = Self::hash_secret(secret);
        IssuedApiKey {
            key,
            prefix,
            secret_hash,
        }
    }

    /// Generates a fresh `msb_<8>` prefix from lowercase ASCII letters and digits.
    pub fn random_prefix() -> String {
        let raw = ms_core::tokens::random_bytes(API_KEY_PREFIX_CHARS);
        let mut out = String::with_capacity(API_KEY_MARKER.len() + 1 + API_KEY_PREFIX_CHARS);
        out.push_str(API_KEY_MARKER);
        out.push('_');
        for byte in raw {
            let idx = (byte as usize) % PREFIX_ALPHABET.len();
            out.push(PREFIX_ALPHABET[idx] as char);
        }
        out
    }

    /// Joins `prefix` (`msb_<8>`) and `secret` (`<43>`).
    pub fn text(prefix: &str, secret: &str) -> String {
        format!("{prefix}_{secret}")
    }

    /// Computes SHA-256 hex of the 43-char secret (`Tokens.sha256Hex(secret)`).
    pub fn hash_secret(secret: &str) -> String {
        sha256_hex(secret.as_bytes())
    }

    /// Parses a presented key strictly without trimming or repairing.
    pub fn parse(presented: &str) -> Option<ApiKeyParts> {
        if presented.len() != API_KEY_TOTAL_CHARS || !presented.is_ascii() {
            return None;
        }
        let bytes = presented.as_bytes();
        let prefix_start = API_KEY_MARKER.len() + 1;
        let prefix_end = prefix_start + API_KEY_PREFIX_CHARS;
        if &bytes[..API_KEY_MARKER.len()] != API_KEY_MARKER.as_bytes() {
            return None;
        }
        if bytes[API_KEY_MARKER.len()] != b'_' || bytes[prefix_end] != b'_' {
            return None;
        }
        let prefix_valid = bytes[prefix_start..prefix_end]
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
        if !prefix_valid {
            return None;
        }
        let secret_slice = &bytes[(prefix_end + 1)..];
        let secret_valid = secret_slice
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_');
        if !secret_valid {
            return None;
        }
        Some(ApiKeyParts {
            prefix: presented[..prefix_end].to_string(),
            secret: presented[(prefix_end + 1)..].to_string(),
        })
    }
}

/// Stored API key row used for authentication checks (`StoredApiKey`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredApiKey {
    pub id: String,
    pub team: String,
    pub prefix: String,
    pub secret_hash: String,
    pub revoked_at: Option<i64>,
}

/// Public panel view of an API key (never exposes key text or secret hash).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiKeyRecord {
    pub id: String,
    pub team: String,
    pub prefix: String,
    pub created_at: i64,
    pub last_used_at: Option<i64>,
    pub revoked_at: Option<i64>,
}

impl ApiKeyRecord {
    pub const fn is_revoked(&self) -> bool {
        self.revoked_at.is_some()
    }
}

impl Serialize for ApiKeyRecord {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut s = serializer.serialize_struct("ApiKeyRecord", 6)?;
        s.serialize_field("id", &self.id)?;
        s.serialize_field("team", &self.team)?;
        s.serialize_field("prefix", &self.prefix)?;
        s.serialize_field("createdAt", &iso_utc(self.created_at))?;
        let last_iso = self.last_used_at.map(iso_utc);
        s.serialize_field("lastUsedAt", &last_iso)?;
        let rev_iso = self.revoked_at.map(iso_utc);
        s.serialize_field("revokedAt", &rev_iso)?;
        s.end()
    }
}

/// Authentication refusal reason (`ApiKeyRefusal`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct ApiKeyRefusal {
    pub code: &'static str,
    pub message: &'static str,
}

impl ApiKeyRefusal {
    pub const fn unknown() -> Self {
        Self {
            code: UNKNOWN_KEY_CODE,
            message: "The API key is missing or not one of ours.",
        }
    }

    pub const fn revoked() -> Self {
        Self {
            code: REVOKED_KEY_CODE,
            message: "This API key was revoked.",
        }
    }

    pub fn is_revoked(&self) -> bool {
        self.code == REVOKED_KEY_CODE
    }
}

/// Error returned by `ApiKeyStore::authenticate`.
#[derive(Debug, thiserror::Error)]
pub enum ApiKeyAuthError {
    #[error(transparent)]
    Refused(#[from] ApiKeyRefusal),
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
}

/// SQLite store for the `api_keys` table (`ApiKeyStore.swift`).
#[derive(Clone)]
pub struct ApiKeyStore {
    conn: Arc<Mutex<Connection>>,
}

impl ApiKeyStore {
    /// Maximum number of keys returned by `list_all`.
    pub const MAX_LIST: usize = 500;

    /// Wraps a shared SQLite connection (`root.sqlite3`).
    pub fn from_conn(conn: Arc<Mutex<Connection>>) -> Self {
        Self { conn }
    }

    /// Alias for `from_conn`.
    pub fn new(conn: Arc<Mutex<Connection>>) -> Self {
        Self::from_conn(conn)
    }

    /// Stores a new API key's prefix and SHA-256 secret hash (never the full key text).
    pub fn create(
        &self,
        id: &str,
        team: &str,
        prefix: &str,
        secret_hash: &str,
        now_secs: i64,
    ) -> Result<(), SandboxStoreError> {
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO api_keys (id, team, prefix, secret_hash, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, team, prefix, secret_hash, now_secs],
        )?;
        Ok(())
    }

    /// Finds a stored key by its `msb_<8>` prefix, whether revoked or not.
    pub fn find_by_prefix(&self, prefix: &str) -> Result<Option<StoredApiKey>, SandboxStoreError> {
        let conn = self.conn.lock();
        query_by_prefix(&conn, prefix).map_err(SandboxStoreError::from)
    }

    /// Authenticates a presented `msb_<8>_<43>` key inside `BEGIN IMMEDIATE` and updates `last_used_at`.
    pub fn authenticate(
        &self,
        presented: &str,
        now_secs: i64,
    ) -> Result<StoredApiKey, ApiKeyAuthError> {
        let guard = self.conn.lock();
        in_immediate_tx(&guard, |conn| {
            let Some(parts) = ApiKeyRules::parse(presented) else {
                return Err(ApiKeyAuthError::Refused(ApiKeyRefusal::unknown()));
            };
            let Some(stored) = query_by_prefix(conn, &parts.prefix)? else {
                return Err(ApiKeyAuthError::Refused(ApiKeyRefusal::unknown()));
            };
            if stored.revoked_at.is_some() {
                return Err(ApiKeyAuthError::Refused(ApiKeyRefusal::revoked()));
            }
            let candidate_hash = ApiKeyRules::hash_secret(&parts.secret);
            if !constant_time_eq(candidate_hash.as_bytes(), stored.secret_hash.as_bytes()) {
                return Err(ApiKeyAuthError::Refused(ApiKeyRefusal::unknown()));
            }
            conn.execute(
                "UPDATE api_keys SET last_used_at = ?1 WHERE id = ?2",
                params![now_secs, stored.id],
            )?;
            Ok(stored)
        })
    }

    /// Revokes a live key belonging to `team`. Returns `false` if unknown, wrong team, or already revoked.
    pub fn revoke(
        &self,
        id: &str,
        team: &str,
        now_secs: i64,
    ) -> Result<bool, SandboxStoreError> {
        let conn = self.conn.lock();
        let changed = conn.execute(
            "UPDATE api_keys SET revoked_at = ?1 WHERE id = ?2 AND team = ?3 AND revoked_at IS NULL",
            params![now_secs, id, team],
        )?;
        Ok(changed > 0)
    }

    /// Lists all keys of a single team, oldest first (`ORDER BY created_at, rowid`).
    pub fn list(&self, team: &str) -> Result<Vec<ApiKeyRecord>, SandboxStoreError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT id, team, prefix, created_at, last_used_at, revoked_at
             FROM api_keys WHERE team = ?1 ORDER BY created_at, rowid",
        )?;
        let rows = stmt
            .query_map(params![team], read_key_record)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Lists keys across all teams, newest first (`ORDER BY created_at DESC, rowid DESC LIMIT ?`).
    pub fn list_all(&self, limit: usize) -> Result<Vec<ApiKeyRecord>, SandboxStoreError> {
        let size = limit.clamp(1, Self::MAX_LIST) as i64;
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT id, team, prefix, created_at, last_used_at, revoked_at
             FROM api_keys ORDER BY created_at DESC, rowid DESC LIMIT ?1",
        )?;
        let rows = stmt
            .query_map(params![size], read_key_record)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Looks up one key record by its row ID.
    pub fn get(&self, id: &str) -> Result<Option<ApiKeyRecord>, SandboxStoreError> {
        let conn = self.conn.lock();
        let row = conn
            .query_row(
                "SELECT id, team, prefix, created_at, last_used_at, revoked_at
                 FROM api_keys WHERE id = ?1",
                params![id],
                read_key_record,
            )
            .optional()?;
        Ok(row)
    }
}

fn query_by_prefix(conn: &Connection, prefix: &str) -> rusqlite::Result<Option<StoredApiKey>> {
    conn.query_row(
        "SELECT id, team, prefix, secret_hash, revoked_at FROM api_keys WHERE prefix = ?1",
        params![prefix],
        |row| {
            Ok(StoredApiKey {
                id: row.get("id")?,
                team: row.get("team")?,
                prefix: row.get("prefix")?,
                secret_hash: row.get("secret_hash")?,
                revoked_at: row.get("revoked_at")?,
            })
        },
    )
    .optional()
}

fn read_key_record(row: &rusqlite::Row<'_>) -> rusqlite::Result<ApiKeyRecord> {
    Ok(ApiKeyRecord {
        id: row.get("id")?,
        team: row.get("team")?,
        prefix: row.get("prefix")?,
        created_at: row.get("created_at")?,
        last_used_at: row.get("last_used_at")?,
        revoked_at: row.get("revoked_at")?,
    })
}
