//! `McpTokenStore`: MCP API tokens (`api_tokens`, `msk_` SHA-256 hex, 60s `last_used_at` throttle, client info, revocation).

use parking_lot::Mutex;
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::BTreeSet;
use std::sync::Arc;

use super::models::{McpScope, McpStoreError};

/// Stored MCP API token record (`McpTokenRecord`). Never contains raw token or token hash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpTokenRecord {
    pub id: String,
    pub name: String,
    pub prefix: String,
    pub person_id: String,
    pub scopes: BTreeSet<McpScope>,
    pub created_by: String,
    pub created_at: i64,
    pub expires_at: i64,
    pub last_used_at: Option<i64>,
    pub revoked_at: Option<i64>,
    pub client_name: Option<String>,
    pub client_version: Option<String>,
}

impl McpTokenRecord {
    /// Returns `Some("revoked")`, `Some("expired")`, or `None` when usable at `now_secs`.
    pub const fn refusal(&self, now_secs: i64) -> Option<&'static str> {
        if self.revoked_at.is_some() {
            return Some("revoked");
        }
        if self.expires_at <= now_secs {
            return Some("expired");
        }
        None
    }
}

/// Parameters to insert a new MCP API token (`NewMcpToken`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewMcpToken {
    pub id: String,
    pub name: String,
    pub prefix: String,
    pub person_id: String,
    pub token_hash: String,
    pub scopes: BTreeSet<McpScope>,
    pub created_by: String,
    pub created_at: i64,
    pub expires_at: i64,
}

/// SQLite store for the `api_tokens` table (`McpTokenStore.swift`).
#[derive(Clone)]
pub struct McpTokenStore {
    conn: Arc<Mutex<Connection>>,
}

impl McpTokenStore {
    /// Minimum step in seconds before `last_used_at` advances again (`60` seconds).
    pub const LAST_USED_STEP_SECONDS: i64 = 60;

    /// Wraps a shared SQLite connection (`root.sqlite3`).
    pub fn from_conn(conn: Arc<Mutex<Connection>>) -> Self {
        Self { conn }
    }

    /// Alias for `from_conn`.
    pub fn new(conn: Arc<Mutex<Connection>>) -> Self {
        Self::from_conn(conn)
    }

    /// Inserts a new MCP token row (`token_hash` is SHA-256 hex of the full `msk_<43>` token).
    pub fn create(&self, token: &NewMcpToken) -> Result<(), McpStoreError> {
        let scopes_json = McpScope::encode_json(&token.scopes);
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO api_tokens (id, name, prefix, person_id, token_hash, scopes_json, created_by, created_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                token.id,
                token.name,
                token.prefix,
                token.person_id,
                token.token_hash,
                scopes_json,
                token.created_by,
                token.created_at,
                token.expires_at,
            ],
        )?;
        Ok(())
    }

    /// Finds a token by its SHA-256 hex (`token_hash`), whether active, expired, or revoked.
    pub fn find_by_hash(&self, hash: &str) -> Result<Option<McpTokenRecord>, McpStoreError> {
        let conn = self.conn.lock();
        conn.query_row(
            "SELECT id, name, prefix, person_id, scopes_json, created_by, created_at, expires_at,
                    last_used_at, revoked_at, client_name, client_version
             FROM api_tokens WHERE token_hash = ?1",
            params![hash],
            read_token_row,
        )
        .optional()
        .map_err(McpStoreError::from)
    }

    /// Fetches a token by ID.
    pub fn get(&self, id: &str) -> Result<Option<McpTokenRecord>, McpStoreError> {
        let conn = self.conn.lock();
        conn.query_row(
            "SELECT id, name, prefix, person_id, scopes_json, created_by, created_at, expires_at,
                    last_used_at, revoked_at, client_name, client_version
             FROM api_tokens WHERE id = ?1",
            params![id],
            read_token_row,
        )
        .optional()
        .map_err(McpStoreError::from)
    }

    /// Lists all tokens newest first (`ORDER BY created_at DESC, rowid DESC`), including revoked ones.
    pub fn list(&self) -> Result<Vec<McpTokenRecord>, McpStoreError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT id, name, prefix, person_id, scopes_json, created_by, created_at, expires_at,
                    last_used_at, revoked_at, client_name, client_version
             FROM api_tokens ORDER BY created_at DESC, rowid DESC",
        )?;
        let rows = stmt
            .query_map([], read_token_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Revokes a token idempotently. Returns `false` if not found or already revoked.
    pub fn revoke(&self, id: &str, now_secs: i64) -> Result<bool, McpStoreError> {
        let conn = self.conn.lock();
        let changed = conn.execute(
            "UPDATE api_tokens SET revoked_at = ?1 WHERE id = ?2 AND revoked_at IS NULL",
            params![now_secs, id],
        )?;
        Ok(changed > 0)
    }

    /// Stores client name and version reported during MCP `initialize`.
    pub fn set_client(
        &self,
        id: &str,
        name: Option<&str>,
        version: Option<&str>,
    ) -> Result<(), McpStoreError> {
        let conn = self.conn.lock();
        conn.execute(
            "UPDATE api_tokens SET client_name = ?1, client_version = ?2 WHERE id = ?3",
            params![name, version, id],
        )?;
        Ok(())
    }

    /// Counts non-revoked tokens belonging to `person_id`.
    pub fn live_count(&self, person_id: &str) -> Result<i64, McpStoreError> {
        let conn = self.conn.lock();
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM api_tokens WHERE person_id = ?1 AND revoked_at IS NULL",
            params![person_id],
            |row| row.get(0),
        )?;
        Ok(count)
    }

    /// Latest `last_used_at` across all tokens of `person_id`.
    pub fn last_used(&self, person_id: &str) -> Result<Option<i64>, McpStoreError> {
        let conn = self.conn.lock();
        let latest: Option<i64> = conn.query_row(
            "SELECT MAX(last_used_at) FROM api_tokens WHERE person_id = ?1",
            params![person_id],
            |row| row.get(0),
        )?;
        Ok(latest)
    }

    /// Updates `last_used_at` throttled to at most once every 60 seconds (`last_used_at <= now - 60`).
    /// Note: Swift checks `last_used_at <= now - 60`: so at `now + 30` it skips, at `now + 60` or `now + 61` it updates.
    pub fn touch(&self, id: &str, now_secs: i64) -> Result<bool, McpStoreError> {
        let threshold = now_secs - Self::LAST_USED_STEP_SECONDS;
        let conn = self.conn.lock();
        let changed = conn.execute(
            "UPDATE api_tokens SET last_used_at = ?1
             WHERE id = ?2 AND (last_used_at IS NULL OR last_used_at <= ?3)",
            params![now_secs, id, threshold],
        )?;
        Ok(changed > 0)
    }
}

fn read_token_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<McpTokenRecord> {
    let scopes_json: String = row.get("scopes_json")?;
    Ok(McpTokenRecord {
        id: row.get("id")?,
        name: row.get("name")?,
        prefix: row.get("prefix")?,
        person_id: row.get("person_id")?,
        scopes: McpScope::decode_json(&scopes_json),
        created_by: row.get("created_by")?,
        created_at: row.get("created_at")?,
        expires_at: row.get("expires_at")?,
        last_used_at: row.get("last_used_at")?,
        revoked_at: row.get("revoked_at")?,
        client_name: row.get("client_name")?,
        client_version: row.get("client_version")?,
    })
}
