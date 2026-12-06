//! `McpPeopleStore`: MCP people (`mcp_people`), case-insensitive unique names, scopes/quotas updates, and enable/disable.

use parking_lot::Mutex;
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::BTreeSet;
use std::sync::Arc;

use super::models::{in_immediate_tx, McpQuotas, McpScope, McpStoreError};

/// Stored MCP person record (`McpPersonRecord`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpPersonRecord {
    pub id: String,
    pub name: String,
    pub scopes: BTreeSet<McpScope>,
    pub quotas: McpQuotas,
    pub created_at: i64,
    pub disabled_at: Option<i64>,
}

impl McpPersonRecord {
    pub const fn is_disabled(&self) -> bool {
        self.disabled_at.is_some()
    }

    /// Actor string written to `audit_log` and `commands` (`mcp:<name>`).
    pub fn actor(&self) -> String {
        format!("mcp:{}", self.name)
    }
}

/// SQLite store for the `mcp_people` table (`McpPeopleStore.swift`).
#[derive(Clone)]
pub struct McpPeopleStore {
    conn: Arc<Mutex<Connection>>,
}

impl McpPeopleStore {
    /// Wraps a shared SQLite connection (`root.sqlite3`).
    pub fn from_conn(conn: Arc<Mutex<Connection>>) -> Self {
        Self { conn }
    }

    /// Alias for `from_conn`.
    pub fn new(conn: Arc<Mutex<Connection>>) -> Self {
        Self::from_conn(conn)
    }

    /// Creates a person inside `BEGIN IMMEDIATE`, enforcing case-insensitive name uniqueness (`COLLATE NOCASE`).
    pub fn create(
        &self,
        id: &str,
        name: &str,
        scopes: &BTreeSet<McpScope>,
        quotas: McpQuotas,
        now_secs: i64,
    ) -> Result<McpPersonRecord, McpStoreError> {
        let guard = self.conn.lock();
        in_immediate_tx(&guard, |conn| {
            if query_by_name(conn, name)?.is_some() {
                return Err(McpStoreError::NameTaken);
            }
            let scopes_json = McpScope::encode_json(scopes);
            let quotas_json = quotas.encode_json();
            let res = conn.execute(
                "INSERT INTO mcp_people (id, name, scopes_json, quotas_json, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![id, name, scopes_json, quotas_json, now_secs],
            );
            if let Err(err) = res {
                return Err(map_insert_err(err));
            }
            Ok(McpPersonRecord {
                id: id.to_string(),
                name: name.to_string(),
                scopes: scopes.clone(),
                quotas,
                created_at: now_secs,
                disabled_at: None,
            })
        })
    }

    /// Looks up a person by ID.
    pub fn get(&self, id: &str) -> Result<Option<McpPersonRecord>, McpStoreError> {
        let conn = self.conn.lock();
        query_by_id(&conn, id).map_err(McpStoreError::from)
    }

    /// Finds a person by name ignoring ASCII case (`COLLATE NOCASE`).
    pub fn find_by_name(&self, name: &str) -> Result<Option<McpPersonRecord>, McpStoreError> {
        let conn = self.conn.lock();
        query_by_name(&conn, name).map_err(McpStoreError::from)
    }

    /// Lists all people ordered by `name COLLATE NOCASE`.
    pub fn list(&self) -> Result<Vec<McpPersonRecord>, McpStoreError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT id, name, scopes_json, quotas_json, created_at, disabled_at
             FROM mcp_people ORDER BY name COLLATE NOCASE",
        )?;
        let rows = stmt
            .query_map([], read_person_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Updates `scopes` and/or `quotas` for `id`, preserving whichever is `None`.
    pub fn change(
        &self,
        id: &str,
        scopes: Option<&BTreeSet<McpScope>>,
        quotas: Option<McpQuotas>,
    ) -> Result<(), McpStoreError> {
        let guard = self.conn.lock();
        in_immediate_tx(&guard, |conn| {
            let Some(current) = query_by_id(conn, id)? else {
                return Err(McpStoreError::NotFound);
            };
            let next_scopes = scopes.unwrap_or(&current.scopes);
            let next_quotas = quotas.unwrap_or(current.quotas);
            conn.execute(
                "UPDATE mcp_people SET scopes_json = ?1, quotas_json = ?2 WHERE id = ?3",
                params![
                    McpScope::encode_json(next_scopes),
                    next_quotas.encode_json(),
                    id
                ],
            )?;
            Ok(())
        })
    }

    /// Sets or clears `disabled_at`. Returns `true` when the state changed.
    pub fn set_disabled(
        &self,
        id: &str,
        disabled: bool,
        now_secs: i64,
    ) -> Result<bool, McpStoreError> {
        let conn = self.conn.lock();
        if disabled {
            let changed = conn.execute(
                "UPDATE mcp_people SET disabled_at = ?1 WHERE id = ?2 AND disabled_at IS NULL",
                params![now_secs, id],
            )?;
            return Ok(changed > 0);
        }
        let changed = conn.execute(
            "UPDATE mcp_people SET disabled_at = NULL WHERE id = ?1 AND disabled_at IS NOT NULL",
            params![id],
        )?;
        Ok(changed > 0)
    }

    /// Convenience helper to disable a person.
    pub fn disable(&self, id: &str, now_secs: i64) -> Result<bool, McpStoreError> {
        self.set_disabled(id, true, now_secs)
    }

    /// Convenience helper to enable a disabled person.
    pub fn enable(&self, id: &str) -> Result<bool, McpStoreError> {
        self.set_disabled(id, false, 0)
    }
}

fn map_insert_err(err: rusqlite::Error) -> McpStoreError {
    let is_constraint = matches!(
        &err,
        rusqlite::Error::SqliteFailure(ffi_err, _)
            if ffi_err.code == rusqlite::ErrorCode::ConstraintViolation
    );
    if is_constraint {
        return McpStoreError::NameTaken;
    }
    McpStoreError::Sqlite(err)
}

fn query_by_id(conn: &Connection, id: &str) -> rusqlite::Result<Option<McpPersonRecord>> {
    conn.query_row(
        "SELECT id, name, scopes_json, quotas_json, created_at, disabled_at
         FROM mcp_people WHERE id = ?1",
        params![id],
        read_person_row,
    )
    .optional()
}

fn query_by_name(conn: &Connection, name: &str) -> rusqlite::Result<Option<McpPersonRecord>> {
    conn.query_row(
        "SELECT id, name, scopes_json, quotas_json, created_at, disabled_at
         FROM mcp_people WHERE name = ?1 COLLATE NOCASE",
        params![name],
        read_person_row,
    )
    .optional()
}

fn read_person_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<McpPersonRecord> {
    let scopes_json: String = row.get("scopes_json")?;
    let quotas_json: String = row.get("quotas_json")?;
    Ok(McpPersonRecord {
        id: row.get("id")?,
        name: row.get("name")?,
        scopes: McpScope::decode_json(&scopes_json),
        quotas: McpQuotas::decode_stored(&quotas_json),
        created_at: row.get("created_at")?,
        disabled_at: row.get("disabled_at")?,
    })
}
