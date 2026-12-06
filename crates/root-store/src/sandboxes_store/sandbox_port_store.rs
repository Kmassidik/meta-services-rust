//! `SandboxPortStore`: exposed public ports per sandbox (`sandbox_ports`, `1..=65535`, unique `label`, `ON DELETE CASCADE`).

use parking_lot::Mutex;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

use super::models::{in_immediate_tx, SandboxStoreError};

/// Minimum valid TCP port.
pub const MIN_PORT: i64 = 1;

/// Maximum valid TCP port.
pub const MAX_PORT: i64 = 65_535;

/// Exposed sandbox port record (`SandboxPortRecord`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxPortRecord {
    pub sandbox: String,
    pub port: i64,
    pub label: String,
    pub created_at: i64,
}

/// SQLite store for the `sandbox_ports` table (`SandboxPortStore.swift`).
#[derive(Clone)]
pub struct SandboxPortStore {
    conn: Arc<Mutex<Connection>>,
}

impl SandboxPortStore {
    /// Wraps a shared SQLite connection (`root.sqlite3`).
    pub fn from_conn(conn: Arc<Mutex<Connection>>) -> Self {
        Self { conn }
    }

    /// Alias for `from_conn`.
    pub fn new(conn: Arc<Mutex<Connection>>) -> Self {
        Self::from_conn(conn)
    }

    /// Finds or creates the `(sandbox, port)` exposure inside `BEGIN IMMEDIATE`.
    /// Returns `(record, true)` when newly created, or `(existing, false)` on a repeated expose of the same port.
    pub fn expose(
        &self,
        sandbox: &str,
        port: i64,
        label: &str,
        now_secs: i64,
    ) -> Result<(SandboxPortRecord, bool), SandboxStoreError> {
        if !(MIN_PORT..=MAX_PORT).contains(&port) {
            return Err(SandboxStoreError::InvalidPort(port));
        }
        let guard = self.conn.lock();
        in_immediate_tx(&guard, |conn| {
            if let Some(existing) = query_by_sandbox_port(conn, sandbox, port)? {
                return Ok((existing, false));
            }
            if query_by_label(conn, label)?.is_some() {
                return Err(SandboxStoreError::LabelTaken);
            }
            conn.execute(
                "INSERT INTO sandbox_ports (sandbox, port, label, created_at) VALUES (?1, ?2, ?3, ?4)",
                params![sandbox, port, label, now_secs],
            )?;
            Ok((
                SandboxPortRecord {
                    sandbox: sandbox.to_string(),
                    port,
                    label: label.to_string(),
                    created_at: now_secs,
                },
                true,
            ))
        })
    }

    /// Looks up a port record by its opaque public `label`.
    pub fn find_by_label(&self, label: &str) -> Result<Option<SandboxPortRecord>, SandboxStoreError> {
        let conn = self.conn.lock();
        query_by_label(&conn, label).map_err(SandboxStoreError::from)
    }

    /// Looks up a port record by `(sandbox, port)`.
    pub fn find_by_sandbox_port(
        &self,
        sandbox: &str,
        port: i64,
    ) -> Result<Option<SandboxPortRecord>, SandboxStoreError> {
        let conn = self.conn.lock();
        query_by_sandbox_port(&conn, sandbox, port).map_err(SandboxStoreError::from)
    }

    /// Lists all exposed ports for `sandbox`, oldest first (`ORDER BY created_at, port`).
    pub fn list(&self, sandbox: &str) -> Result<Vec<SandboxPortRecord>, SandboxStoreError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT sandbox, port, label, created_at
             FROM sandbox_ports WHERE sandbox = ?1 ORDER BY created_at, port",
        )?;
        let rows = stmt
            .query_map(params![sandbox], read_port_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}

fn query_by_label(conn: &Connection, label: &str) -> rusqlite::Result<Option<SandboxPortRecord>> {
    conn.query_row(
        "SELECT sandbox, port, label, created_at FROM sandbox_ports WHERE label = ?1",
        params![label],
        read_port_row,
    )
    .optional()
}

fn query_by_sandbox_port(
    conn: &Connection,
    sandbox: &str,
    port: i64,
) -> rusqlite::Result<Option<SandboxPortRecord>> {
    conn.query_row(
        "SELECT sandbox, port, label, created_at
         FROM sandbox_ports WHERE sandbox = ?1 AND port = ?2",
        params![sandbox, port],
        read_port_row,
    )
    .optional()
}

fn read_port_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SandboxPortRecord> {
    Ok(SandboxPortRecord {
        sandbox: row.get("sandbox")?,
        port: row.get("port")?,
        label: row.get("label")?,
        created_at: row.get("created_at")?,
    })
}
