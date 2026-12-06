//! `McpWorkloadStore`: VM ownership and quota reservations per person (`token_workloads`).

use parking_lot::Mutex;
use rusqlite::{params, Connection, OptionalExtension};
use std::sync::Arc;

use super::models::{in_immediate_tx, McpStoreError, McpUsage, McpWish};

/// Stored VM reservation / ownership row (`McpWorkloadRow`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpWorkloadRow {
    pub id: i64,
    pub person_id: String,
    pub token_id: String,
    pub machine_id: String,
    pub workload_id: Option<String>,
    pub request_id: String,
    pub command_id: Option<String>,
    pub vcpu: i64,
    pub ram_mb: i64,
    pub disk_gb: i64,
    pub created_at: i64,
}

/// Parameters for reserving a new VM slot before dispatching the helper command (`NewMcpWorkload`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewMcpWorkload {
    pub person_id: String,
    pub token_id: String,
    pub machine_id: String,
    pub request_id: String,
    pub idempotency_key: Option<String>,
    pub wish: McpWish,
    pub created_at: i64,
}

/// SQLite store for the `token_workloads` table (`McpWorkloadStore.swift`).
#[derive(Clone)]
pub struct McpWorkloadStore {
    conn: Arc<Mutex<Connection>>,
}

impl McpWorkloadStore {
    /// Lookback window for daily create quotas (`86_400` seconds).
    pub const DAY_SECONDS: i64 = 86_400;

    /// Wraps a shared SQLite connection (`root.sqlite3`).
    pub fn from_conn(conn: Arc<Mutex<Connection>>) -> Self {
        Self { conn }
    }

    /// Alias for `from_conn`.
    pub fn new(conn: Arc<Mutex<Connection>>) -> Self {
        Self::from_conn(conn)
    }

    /// Reserves a VM slot inside `BEGIN IMMEDIATE` and returns the new `token_workloads.id`.
    pub fn reserve(&self, item: &NewMcpWorkload) -> Result<i64, McpStoreError> {
        let guard = self.conn.lock();
        in_immediate_tx(&guard, |conn| {
            conn.execute(
                "INSERT INTO token_workloads
                 (person_id, token_id, machine_id, request_id, idempotency_key, vcpu, ram_mb, disk_gb, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    item.person_id,
                    item.token_id,
                    item.machine_id,
                    item.request_id,
                    item.idempotency_key,
                    item.wish.vcpu,
                    item.wish.ram_mb,
                    item.wish.disk_gb,
                    item.created_at,
                ],
            )?;
            Ok(conn.last_insert_rowid())
        })
    }

    /// Attaches the dispatched `command_id` to a reserved row (`attach`).
    pub fn attach_command(&self, row_id: i64, command_id: &str) -> Result<bool, McpStoreError> {
        let conn = self.conn.lock();
        let changed = conn.execute(
            "UPDATE token_workloads SET command_id = ?1 WHERE id = ?2",
            params![command_id, row_id],
        )?;
        Ok(changed > 0)
    }

    /// Attaches the created `workload_id` once the machine reports it (`setWorkload` / `attach_workload`).
    /// Partial unique index `(machine_id, workload_id) WHERE workload_id IS NOT NULL` prevents duplicate assignment.
    pub fn attach_workload(&self, row_id: i64, workload_id: &str) -> Result<bool, McpStoreError> {
        let conn = self.conn.lock();
        let changed = conn.execute(
            "UPDATE token_workloads SET workload_id = ?1 WHERE id = ?2 AND workload_id IS NULL",
            params![workload_id, row_id],
        )?;
        Ok(changed > 0)
    }

    /// Alias matching Swift `setWorkload`.
    pub fn set_workload(&self, row_id: i64, workload_id: &str) -> Result<bool, McpStoreError> {
        self.attach_workload(row_id, workload_id)
    }

    /// Removes a reservation completely when the create command was never accepted by the machine (`remove`).
    pub fn remove(&self, row_id: i64) -> Result<bool, McpStoreError> {
        let conn = self.conn.lock();
        let changed = conn.execute("DELETE FROM token_workloads WHERE id = ?1", params![row_id])?;
        Ok(changed > 0)
    }

    /// Marks a workload deleted (`deleted_at = now_secs`), freeing live quota while keeping daily create history.
    pub fn mark_deleted(&self, row_id: i64, now_secs: i64) -> Result<bool, McpStoreError> {
        let conn = self.conn.lock();
        let changed = conn.execute(
            "UPDATE token_workloads SET deleted_at = ?1 WHERE id = ?2 AND deleted_at IS NULL",
            params![now_secs, row_id],
        )?;
        Ok(changed > 0)
    }

    /// Lists all active (non-deleted) workloads for `person_id`, oldest first (`alive` / `active_for_person`).
    pub fn active_for_person(&self, person_id: &str) -> Result<Vec<McpWorkloadRow>, McpStoreError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT id, person_id, token_id, machine_id, workload_id, request_id, command_id, vcpu, ram_mb, disk_gb, created_at
             FROM token_workloads WHERE person_id = ?1 AND deleted_at IS NULL ORDER BY id",
        )?;
        let rows = stmt
            .query_map(params![person_id], read_workload_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Alias matching Swift `alive(person:)`.
    pub fn alive(&self, person_id: &str) -> Result<Vec<McpWorkloadRow>, McpStoreError> {
        self.active_for_person(person_id)
    }

    /// Finds a specific live workload owned by `person_id`.
    pub fn find(
        &self,
        person_id: &str,
        machine_id: &str,
        workload_id: &str,
    ) -> Result<Option<McpWorkloadRow>, McpStoreError> {
        let conn = self.conn.lock();
        conn.query_row(
            "SELECT id, person_id, token_id, machine_id, workload_id, request_id, command_id, vcpu, ram_mb, disk_gb, created_at
             FROM token_workloads
             WHERE person_id = ?1 AND machine_id = ?2 AND workload_id = ?3 AND deleted_at IS NULL",
            params![person_id, machine_id, workload_id],
            read_workload_row,
        )
        .optional()
        .map_err(McpStoreError::from)
    }

    /// Finds the live workload row created by `request_id`.
    pub fn row_for_request(&self, request_id: &str) -> Result<Option<McpWorkloadRow>, McpStoreError> {
        let conn = self.conn.lock();
        conn.query_row(
            "SELECT id, person_id, token_id, machine_id, workload_id, request_id, command_id, vcpu, ram_mb, disk_gb, created_at
             FROM token_workloads WHERE request_id = ?1 AND deleted_at IS NULL",
            params![request_id],
            read_workload_row,
        )
        .optional()
        .map_err(McpStoreError::from)
    }

    /// Counts workloads created by `person_id` strictly after `since_secs` (`created_at > ?`, matching Swift `McpWorkloadStore`).
    pub fn creates_since(&self, person_id: &str, since_secs: i64) -> Result<i64, McpStoreError> {
        let conn = self.conn.lock();
        count_creates_after(&conn, person_id, since_secs).map_err(McpStoreError::from)
    }

    /// Computes live VM totals and 24-hour creation count across all tokens of `person_id`.
    pub fn usage(&self, person_id: &str, now_secs: i64) -> Result<McpUsage, McpStoreError> {
        let conn = self.conn.lock();
        let (alive_vms, vcpu, ram_mb, disk_gb): (i64, i64, i64, i64) = conn.query_row(
            "SELECT COUNT(*), COALESCE(SUM(vcpu), 0), COALESCE(SUM(ram_mb), 0), COALESCE(SUM(disk_gb), 0)
             FROM token_workloads WHERE person_id = ?1 AND deleted_at IS NULL",
            params![person_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )?;
        let creates_last_day = count_creates_after(&conn, person_id, now_secs - Self::DAY_SECONDS)?;
        Ok(McpUsage {
            alive_vms,
            vcpu,
            ram_mb,
            disk_gb,
            creates_last_day,
        })
    }
}

fn count_creates_after(
    conn: &Connection,
    person_id: &str,
    after_secs: i64,
) -> rusqlite::Result<i64> {
    conn.query_row(
        "SELECT COUNT(*) FROM token_workloads WHERE person_id = ?1 AND created_at > ?2",
        params![person_id, after_secs],
        |row| row.get(0),
    )
}

fn read_workload_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<McpWorkloadRow> {
    Ok(McpWorkloadRow {
        id: row.get("id")?,
        person_id: row.get("person_id")?,
        token_id: row.get("token_id")?,
        machine_id: row.get("machine_id")?,
        workload_id: row.get("workload_id")?,
        request_id: row.get("request_id")?,
        command_id: row.get("command_id")?,
        vcpu: row.get("vcpu")?,
        ram_mb: row.get("ram_mb")?,
        disk_gb: row.get("disk_gb")?,
        created_at: row.get("created_at")?,
    })
}
