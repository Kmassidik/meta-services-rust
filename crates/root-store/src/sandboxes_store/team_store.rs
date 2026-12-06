//! `TeamStore`: sandbox teams, case-insensitive lookup, and default `"Our apps"` team seeding.

use parking_lot::Mutex;
use rusqlite::{params, Connection, OptionalExtension};
use std::sync::Arc;

use super::models::{in_immediate_tx, SandboxStoreError, TeamLimits, TeamRecord};

/// Default team name created on demand when no team is specified (`SandboxTeamRules.defaultTeamName`).
pub const DEFAULT_TEAM_NAME: &str = "Our apps";

/// Default team ID derived from `"Our apps"`.
pub const DEFAULT_TEAM_ID: &str = "our-apps";

/// Maximum length of a cleaned team name (`SandboxTeamRules.nameMax`).
pub const MAX_TEAM_NAME_LEN: usize = 48;

/// Maximum length of a generated team ID (`SandboxTeamRules.idMax`).
pub const MAX_TEAM_ID_LEN: usize = 32;

/// SQLite store for the `teams` table.
#[derive(Clone)]
pub struct TeamStore {
    conn: Arc<Mutex<Connection>>,
}

impl TeamStore {
    /// Wraps a shared SQLite connection (`root.sqlite3`).
    pub fn from_conn(conn: Arc<Mutex<Connection>>) -> Self {
        Self { conn }
    }

    /// Alias for `from_conn`.
    pub fn new(conn: Arc<Mutex<Connection>>) -> Self {
        Self::from_conn(conn)
    }

    /// Creates a team with explicit limits inside `BEGIN IMMEDIATE`, checking `COLLATE NOCASE` name uniqueness.
    pub fn create(
        &self,
        id: &str,
        name: &str,
        limits: TeamLimits,
        now_secs: i64,
    ) -> Result<TeamRecord, SandboxStoreError> {
        let guard = self.conn.lock();
        in_immediate_tx(&guard, |conn| {
            let duplicate: Option<String> = conn
                .query_row(
                    "SELECT id FROM teams WHERE name = ?1 COLLATE NOCASE",
                    params![name],
                    |row| row.get(0),
                )
                .optional()?;
            if duplicate.is_some() {
                return Err(SandboxStoreError::Sqlite(
                    rusqlite::Error::SqliteFailure(
                        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CONSTRAINT),
                        Some("UNIQUE constraint failed: teams.name (COLLATE NOCASE)".to_string()),
                    ),
                ));
            }
            conn.execute(
                "INSERT INTO teams (id, name, created_at, max_running, max_vcpu, max_ram_mb, max_sandboxes_per_hour)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    id,
                    name,
                    now_secs,
                    limits.max_running,
                    limits.max_vcpu,
                    limits.max_ram_mb,
                    limits.max_sandboxes_per_hour
                ],
            )?;
            Ok(TeamRecord {
                id: id.to_string(),
                name: name.to_string(),
                created_at: now_secs,
                limits,
            })
        })
    }

    /// Returns the default `"Our apps"` team (`max_running=10, max_vcpu=8, max_ram_mb=8192, max_sandboxes_per_hour=60`),
    /// creating it if not yet present.
    pub fn ensure_default_team(&self, now_secs: i64) -> Result<TeamRecord, SandboxStoreError> {
        let guard = self.conn.lock();
        in_immediate_tx(&guard, |conn| {
            if let Some(existing) = query_by_name(conn, DEFAULT_TEAM_NAME)? {
                return Ok(existing);
            }
            let limits = TeamLimits::standard();
            conn.execute(
                "INSERT INTO teams (id, name, created_at, max_running, max_vcpu, max_ram_mb, max_sandboxes_per_hour)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    DEFAULT_TEAM_ID,
                    DEFAULT_TEAM_NAME,
                    now_secs,
                    limits.max_running,
                    limits.max_vcpu,
                    limits.max_ram_mb,
                    limits.max_sandboxes_per_hour
                ],
            )?;
            Ok(TeamRecord {
                id: DEFAULT_TEAM_ID.to_string(),
                name: DEFAULT_TEAM_NAME.to_string(),
                created_at: now_secs,
                limits,
            })
        })
    }

    /// Looks up a team by ID.
    pub fn get(&self, id: &str) -> Result<Option<TeamRecord>, SandboxStoreError> {
        let conn = self.conn.lock();
        let row = conn
            .query_row(
                "SELECT id, name, created_at, max_running, max_vcpu, max_ram_mb, max_sandboxes_per_hour
                 FROM teams WHERE id = ?1",
                params![id],
                read_team_row,
            )
            .optional()?;
        Ok(row)
    }

    /// Returns a team's display name by ID, or `None` if not found.
    pub fn name_of(&self, team_id: &str) -> Result<Option<String>, SandboxStoreError> {
        let conn = self.conn.lock();
        let name = conn
            .query_row(
                "SELECT name FROM teams WHERE id = ?1",
                params![team_id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(name)
    }

    /// Returns a team's limits by ID, or `None` if not found.
    pub fn limits_of(&self, team_id: &str) -> Result<Option<TeamLimits>, SandboxStoreError> {
        Ok(self.get(team_id)?.map(|t| t.limits))
    }

    /// Finds a team by name ignoring ASCII case (`COLLATE NOCASE`).
    pub fn find_by_name(&self, name: &str) -> Result<Option<TeamRecord>, SandboxStoreError> {
        let conn = self.conn.lock();
        query_by_name(&conn, name)
    }

    /// Lists all teams ordered by name.
    pub fn list(&self) -> Result<Vec<TeamRecord>, SandboxStoreError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT id, name, created_at, max_running, max_vcpu, max_ram_mb, max_sandboxes_per_hour
             FROM teams ORDER BY name",
        )?;
        let rows = stmt
            .query_map([], read_team_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Updates a team's limits. Returns `false` if no team exists with `team_id`.
    pub fn set_limits(
        &self,
        limits: TeamLimits,
        team_id: &str,
    ) -> Result<bool, SandboxStoreError> {
        let conn = self.conn.lock();
        let changed = conn.execute(
            "UPDATE teams
             SET max_running = ?1, max_vcpu = ?2, max_ram_mb = ?3, max_sandboxes_per_hour = ?4
             WHERE id = ?5",
            params![
                limits.max_running,
                limits.max_vcpu,
                limits.max_ram_mb,
                limits.max_sandboxes_per_hour,
                team_id
            ],
        )?;
        Ok(changed > 0)
    }
}

fn query_by_name(conn: &Connection, name: &str) -> Result<Option<TeamRecord>, SandboxStoreError> {
    let row = conn
        .query_row(
            "SELECT id, name, created_at, max_running, max_vcpu, max_ram_mb, max_sandboxes_per_hour
             FROM teams WHERE name = ?1 COLLATE NOCASE",
            params![name],
            read_team_row,
        )
        .optional()?;
    Ok(row)
}

fn read_team_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TeamRecord> {
    Ok(TeamRecord {
        id: row.get("id")?,
        name: row.get("name")?,
        created_at: row.get("created_at")?,
        limits: TeamLimits {
            max_running: row.get("max_running")?,
            max_vcpu: row.get("max_vcpu")?,
            max_ram_mb: row.get("max_ram_mb")?,
            max_sandboxes_per_hour: row.get("max_sandboxes_per_hour")?,
        },
    })
}
