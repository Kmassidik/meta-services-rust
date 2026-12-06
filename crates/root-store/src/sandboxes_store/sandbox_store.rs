//! `SandboxStore`: sandbox lifecycle records and atomic `TeamLimits` enforcement inside `BEGIN IMMEDIATE`.

use parking_lot::Mutex;
use rusqlite::{params, Connection, OptionalExtension};
use std::sync::Arc;

use super::models::{
    in_immediate_tx, NewSandbox, SandboxEndReason, SandboxRecord, SandboxState, SandboxStoreError,
    TeamLimitRefusal, TeamLimits, TeamUsage,
};

/// SQLite store for the `sandboxes` table (`SandboxStore.swift`).
#[derive(Clone)]
pub struct SandboxStore {
    conn: Arc<Mutex<Connection>>,
}

impl SandboxStore {
    /// Maximum rows returned in a single `list` or `list_alive` call.
    pub const MAX_LIST: usize = 500;

    /// Wraps a shared SQLite connection (`root.sqlite3`).
    pub fn from_conn(conn: Arc<Mutex<Connection>>) -> Self {
        Self { conn }
    }

    /// Alias for `from_conn`.
    pub fn new(conn: Arc<Mutex<Connection>>) -> Self {
        Self::from_conn(conn)
    }

    /// Checks `TeamLimits` and inserts the sandbox inside a single `BEGIN IMMEDIATE` transaction.
    pub fn create(
        &self,
        new_sbx: &NewSandbox,
        limits: TeamLimits,
        now_secs: i64,
    ) -> Result<SandboxRecord, SandboxStoreError> {
        let guard = self.conn.lock();
        in_immediate_tx(&guard, |conn| {
            let usage = compute_team_usage(conn, &new_sbx.team, now_secs)?;
            if let Some(refusal) = TeamLimitRefusal::check(limits, usage, new_sbx.shape) {
                return Err(SandboxStoreError::LimitRefused(refusal));
            }
            conn.execute(
                "INSERT INTO sandboxes (id, team, machine, state, template, vcpu, ram_mb, disk_mb, created_at, end_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    new_sbx.id,
                    new_sbx.team,
                    new_sbx.machine,
                    new_sbx.state.as_str(),
                    new_sbx.template,
                    new_sbx.shape.vcpu,
                    new_sbx.shape.ram_mb,
                    new_sbx.shape.disk_mb,
                    now_secs,
                    new_sbx.end_at,
                ],
            )?;
            Ok(SandboxRecord {
                id: new_sbx.id.clone(),
                team: new_sbx.team.clone(),
                machine: new_sbx.machine.clone(),
                state: new_sbx.state,
                template: new_sbx.template.clone(),
                vcpu: new_sbx.shape.vcpu,
                ram_mb: new_sbx.shape.ram_mb,
                disk_mb: new_sbx.shape.disk_mb,
                created_at: now_secs,
                end_at: new_sbx.end_at,
                ended_at: None,
                ended_reason: None,
            })
        })
    }

    /// Fetches a single sandbox by ID.
    pub fn get(&self, id: &str) -> Result<Option<SandboxRecord>, SandboxStoreError> {
        let conn = self.conn.lock();
        query_sandbox(&conn, id)
    }

    /// Lists a team's sandboxes newest first (`ORDER BY created_at DESC, id DESC LIMIT ?`).
    pub fn list(&self, team: &str, limit: usize) -> Result<Vec<SandboxRecord>, SandboxStoreError> {
        let size = limit.clamp(1, Self::MAX_LIST) as i64;
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT id, team, machine, state, template, vcpu, ram_mb, disk_mb, created_at, end_at, ended_at, ended_reason
             FROM sandboxes WHERE team = ?1 ORDER BY created_at DESC, id DESC LIMIT ?2",
        )?;
        let rows = stmt.query(params![team, size])?;
        let out = collect_sandboxes(rows);
        out
    }

    /// Lists all living sandboxes (`ended_at IS NULL`) across all teams, newest first.
    pub fn list_alive(&self, limit: usize) -> Result<Vec<SandboxRecord>, SandboxStoreError> {
        let size = limit.clamp(1, Self::MAX_LIST) as i64;
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT id, team, machine, state, template, vcpu, ram_mb, disk_mb, created_at, end_at, ended_at, ended_reason
             FROM sandboxes WHERE ended_at IS NULL ORDER BY created_at DESC, id DESC LIMIT ?1",
        )?;
        let rows = stmt.query(params![size])?;
        let out = collect_sandboxes(rows);
        out
    }

    /// Computes active running resources and hourly creation count for `team`.
    pub fn team_usage(&self, team: &str, now_secs: i64) -> Result<TeamUsage, SandboxStoreError> {
        let conn = self.conn.lock();
        compute_team_usage(&conn, team, now_secs)
    }

    /// Counts how many sandboxes `team` has created at or after `since_secs`.
    pub fn count_created_since(
        &self,
        team: &str,
        since_secs: i64,
    ) -> Result<i64, SandboxStoreError> {
        let conn = self.conn.lock();
        count_created_since_conn(&conn, team, since_secs).map_err(SandboxStoreError::from)
    }

    /// Transitions a living sandbox to another alive state. Returns `false` if not found, already ended, or `state == Ended`.
    pub fn set_state(&self, id: &str, state: SandboxState) -> Result<bool, SandboxStoreError> {
        if !state.is_alive() {
            return Ok(false);
        }
        let conn = self.conn.lock();
        let changed = conn.execute(
            "UPDATE sandboxes SET state = ?1 WHERE id = ?2 AND ended_at IS NULL",
            params![state.as_str(), id],
        )?;
        Ok(changed > 0)
    }

    /// Marks a living sandbox as `Paused` (freeing its compute slot and RAM quota).
    pub fn pause(&self, id: &str) -> Result<bool, SandboxStoreError> {
        self.set_state(id, SandboxState::Paused)
    }

    /// Marks a living sandbox as `Running` (resumed).
    pub fn resume(&self, id: &str) -> Result<bool, SandboxStoreError> {
        self.set_state(id, SandboxState::Running)
    }

    /// Updates `end_at` for a living sandbox (`moveEnd` / `set_end_at`). Returns `false` if ended or missing.
    pub fn set_end_at(&self, id: &str, end_at: i64) -> Result<bool, SandboxStoreError> {
        let conn = self.conn.lock();
        let changed = conn.execute(
            "UPDATE sandboxes SET end_at = ?1 WHERE id = ?2 AND ended_at IS NULL",
            params![end_at, id],
        )?;
        Ok(changed > 0)
    }

    /// Alias matching Swift `moveEnd`.
    pub fn move_end(&self, id: &str, end_at: i64) -> Result<bool, SandboxStoreError> {
        self.set_end_at(id, end_at)
    }

    /// Marks a sandbox ended idempotently (keeps the first `ended_at` and `ended_reason`).
    pub fn end(
        &self,
        id: &str,
        now_secs: i64,
        reason: SandboxEndReason,
    ) -> Result<Option<SandboxRecord>, SandboxStoreError> {
        let conn = self.conn.lock();
        conn.execute(
            "UPDATE sandboxes SET state = ?1, ended_at = ?2, ended_reason = ?3 WHERE id = ?4 AND ended_at IS NULL",
            params![SandboxState::Ended.as_str(), now_secs, reason.as_str(), id],
        )?;
        query_sandbox(&conn, id)
    }
}

fn compute_team_usage(
    conn: &Connection,
    team: &str,
    now_secs: i64,
) -> Result<TeamUsage, SandboxStoreError> {
    let (running, vcpu, ram_mb): (i64, i64, i64) = conn.query_row(
        "SELECT
           COALESCE(SUM(CASE WHEN state IN ('starting', 'running', 'pausing', 'resuming', 'stopping') THEN 1 ELSE 0 END), 0),
           COALESCE(SUM(CASE WHEN state IN ('starting', 'running', 'pausing', 'resuming', 'stopping') THEN vcpu ELSE 0 END), 0),
           COALESCE(SUM(CASE WHEN state IN ('starting', 'running', 'pausing', 'resuming', 'stopping') THEN ram_mb ELSE 0 END), 0)
         FROM sandboxes WHERE team = ?1",
        params![team],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    let since = now_secs - TeamLimits::HOURLY_WINDOW_SECONDS;
    let created_last_hour = count_created_since_conn(conn, team, since)?;
    Ok(TeamUsage {
        running,
        vcpu,
        ram_mb,
        created_last_hour,
    })
}

fn count_created_since_conn(conn: &Connection, team: &str, since_secs: i64) -> rusqlite::Result<i64> {
    conn.query_row(
        "SELECT COUNT(*) FROM sandboxes WHERE team = ?1 AND created_at >= ?2",
        params![team, since_secs],
        |row| row.get(0),
    )
}

fn query_sandbox(conn: &Connection, id: &str) -> Result<Option<SandboxRecord>, SandboxStoreError> {
    let mut stmt = conn.prepare(
        "SELECT id, team, machine, state, template, vcpu, ram_mb, disk_mb, created_at, end_at, ended_at, ended_reason
         FROM sandboxes WHERE id = ?1",
    )?;
    let mut rows = collect_sandboxes(stmt.query(params![id])?)?;
    Ok(rows.pop())
}

fn collect_sandboxes(mut rows: rusqlite::Rows<'_>) -> Result<Vec<SandboxRecord>, SandboxStoreError> {
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let raw_state: String = row.get("state")?;
        let Some(state) = SandboxState::parse(&raw_state) else {
            return Err(SandboxStoreError::UnknownState(raw_state));
        };
        let raw_reason: Option<String> = row.get("ended_reason")?;
        let ended_reason = raw_reason.as_deref().and_then(SandboxEndReason::parse);
        out.push(SandboxRecord {
            id: row.get("id")?,
            team: row.get("team")?,
            machine: row.get("machine")?,
            state,
            template: row.get("template")?,
            vcpu: row.get("vcpu")?,
            ram_mb: row.get("ram_mb")?,
            disk_mb: row.get("disk_mb")?,
            created_at: row.get("created_at")?,
            end_at: row.get("end_at")?,
            ended_at: row.get("ended_at")?,
            ended_reason,
        });
    }
    Ok(out)
}
