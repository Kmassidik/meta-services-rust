//! `SecurityDatabase` schema migrations (`v1` and `v2`) and write/prune half of `SecurityStore`.

use parking_lot::Mutex;
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::models::{
    in_immediate_tx, SecurityBaseline, SecurityEventType, SecurityHelperEvent,
    SecurityMachineState, SecurityPull, SecurityStoreError, SecurityTime, SECURITY_DB_FILENAME,
};

const MIGRATION_STEP_1: &str = "
CREATE TABLE machine_state (
  machine TEXT PRIMARY KEY, cursor TEXT, last_reported TEXT, baseline_json TEXT
);
CREATE TABLE failed_daily (
  day TEXT NOT NULL, machine TEXT NOT NULL, user TEXT NOT NULL DEFAULT '', address TEXT NOT NULL DEFAULT '',
  count INTEGER NOT NULL, last_seen TEXT NOT NULL,
  PRIMARY KEY (day, machine, user, address)
);
CREATE INDEX failed_daily_by_machine ON failed_daily (machine, day);
CREATE INDEX failed_daily_by_address ON failed_daily (address);
CREATE TABLE events (
  id INTEGER PRIMARY KEY, time TEXT NOT NULL, machine TEXT NOT NULL, type TEXT NOT NULL,
  user TEXT, address TEXT, method TEXT, detail TEXT, until_time TEXT, count INTEGER NOT NULL DEFAULT 1
);
CREATE INDEX events_by_time ON events (time);
CREATE INDEX events_by_machine ON events (machine, time);
CREATE INDEX events_by_type ON events (type, time);
CREATE INDEX events_by_address ON events (address);
";

const MIGRATION_STEP_2: &str = "
CREATE TABLE failed_buckets (
  bucket_start TEXT NOT NULL, machine TEXT NOT NULL, user TEXT NOT NULL DEFAULT '', address TEXT NOT NULL DEFAULT '',
  count INTEGER NOT NULL, last_seen TEXT NOT NULL,
  PRIMARY KEY (bucket_start, machine, user, address)
);
CREATE INDEX failed_buckets_by_machine ON failed_buckets (machine, bucket_start);
CREATE VIEW failed_slots AS
  SELECT 'days' AS kind, day AS slot, machine, user, address, count, last_seen, 'f' || rowid AS id FROM failed_daily
  UNION ALL
  SELECT 'buckets' AS kind, bucket_start AS slot, machine, user, address, count, last_seen, 'b' || rowid AS id FROM failed_buckets;
";

/// Returns the sibling `security.sqlite3` path beside `main_db_path`.
pub fn security_db_path_beside(main_db_path: &Path) -> PathBuf {
    match main_db_path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir.join(SECURITY_DB_FILENAME),
        _ => PathBuf::from(SECURITY_DB_FILENAME),
    }
}

/// Applies `security.sqlite3` migrations up to `max_version` (pass `2` for full production schema).
pub fn migrate_security_up_to(conn: &Connection, max_version: i64) -> Result<(), SecurityStoreError> {
    conn.execute_batch("CREATE TABLE IF NOT EXISTS schema_version (version INTEGER NOT NULL);")?;
    let current: i64 = conn.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM schema_version",
        [],
        |row| row.get(0),
    )?;
    let steps: [(i64, &str); 2] = [(1, MIGRATION_STEP_1), (2, MIGRATION_STEP_2)];
    for (ver, sql) in steps {
        if ver > current && ver <= max_version {
            in_immediate_tx(conn, |c| {
                c.execute_batch(sql)?;
                c.execute("INSERT INTO schema_version (version) VALUES (?1)", params![ver])?;
                Ok::<(), SecurityStoreError>(())
            })?;
        }
    }
    Ok(())
}

/// Applies all `security.sqlite3` migrations (`v1` + `v2`).
pub fn migrate_security_db(conn: &Connection) -> Result<(), SecurityStoreError> {
    migrate_security_up_to(conn, 2)
}

/// SQLite store for `security.sqlite3` (`SecurityStore.swift`).
#[derive(Clone)]
pub struct SecurityStore {
    pub(crate) conn: Arc<Mutex<Connection>>,
}

impl SecurityStore {
    /// Wraps a shared `security.sqlite3` connection.
    pub fn from_conn(conn: Arc<Mutex<Connection>>) -> Self {
        Self { conn }
    }

    /// Alias for `from_conn`.
    pub fn new(conn: Arc<Mutex<Connection>>) -> Self {
        Self::from_conn(conn)
    }

    /// Opens (or creates) `security.sqlite3` at `path`, sets WAL + foreign keys, and runs v1..=v2 migrations.
    pub fn open(path: &Path) -> Result<Self, SecurityStoreError> {
        let conn = Connection::open(path)?;
        conn.busy_timeout(std::time::Duration::from_millis(5_000))?;
        conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA journal_mode = WAL;")?;
        migrate_security_db(&conn)?;
        Ok(Self::from_conn(Arc::new(Mutex::new(conn))))
    }

    /// Opens an in-memory `security.sqlite3` migrated to v2 (handy for tests).
    pub fn open_in_memory() -> Result<Self, SecurityStoreError> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        migrate_security_db(&conn)?;
        Ok(Self::from_conn(Arc::new(Mutex::new(conn))))
    }

    /// Returns the underlying `Arc<Mutex<Connection>>`.
    pub fn connection(&self) -> Arc<Mutex<Connection>> {
        Arc::clone(&self.conn)
    }

    /// Reads the stored helper cursor for `machine`.
    pub fn cursor(&self, machine: &str) -> Result<Option<String>, SecurityStoreError> {
        Ok(self.state(machine)?.and_then(|s| s.cursor))
    }

    /// Reads the stored `SecurityMachineState` for `machine`.
    pub fn state(&self, machine: &str) -> Result<Option<SecurityMachineState>, SecurityStoreError> {
        let conn = self.conn.lock();
        conn.query_row(
            "SELECT cursor, last_reported, baseline_json FROM machine_state WHERE machine = ?1",
            params![machine],
            read_machine_state,
        )
        .optional()
        .map_err(SecurityStoreError::from)
    }

    /// Reads all stored `machine_state` rows keyed by machine ID.
    pub fn states(&self) -> Result<HashMap<String, SecurityMachineState>, SecurityStoreError> {
        let conn = self.conn.lock();
        let mut stmt =
            conn.prepare("SELECT machine, cursor, last_reported, baseline_json FROM machine_state")?;
        let mut out = HashMap::new();
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let machine: String = row.get("machine")?;
            let st = read_machine_state(row)?;
            out.entry(machine).or_insert(st);
        }
        Ok(out)
    }

    /// Atomically ingests one page of security events and updates `machine_state` cursor (`record_page` / `store`).
    ///
    /// - Events older than 90d (`retention_cutoff`) are skipped.
    /// - `login`, `blocked`, `unblocked` -> `events` (`count = 1`).
    /// - `failed_login` -> folded into `failed_daily` (`YYYY-MM-DD`) AND (when `>= bucket_retention_cutoff`)
    ///   into `failed_buckets` (`YYYY-MM-DDTHH:MM:00Z`) using `''` sentinel for `None` user/address!
    pub fn record_page(
        &self,
        pull: &SecurityPull,
        machine: &str,
        now_secs: i64,
    ) -> Result<(), SecurityStoreError> {
        let oldest = SecurityTime::retention_cutoff(now_secs);
        let buckets_oldest = SecurityTime::bucket_retention_cutoff(now_secs);
        let baseline_json =
            serde_json::to_string(&pull.baseline).unwrap_or_else(|_| "{}".to_string());
        let reported_text = SecurityTime::text(now_secs);

        let guard = self.conn.lock();
        in_immediate_tx(&guard, |conn| {
            for event in &pull.events {
                if event.time >= oldest {
                    ingest_event(conn, event, machine, buckets_oldest)?;
                }
            }
            conn.execute(
                "INSERT INTO machine_state (machine, cursor, last_reported, baseline_json)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(machine) DO UPDATE SET
                   cursor = excluded.cursor,
                   last_reported = excluded.last_reported,
                   baseline_json = excluded.baseline_json",
                params![machine, pull.cursor, reported_text, baseline_json],
            )?;
            Ok(())
        })
    }

    /// Alias matching Swift `store(_:machine:now:)`.
    pub fn store(
        &self,
        pull: &SecurityPull,
        machine: &str,
        now_secs: i64,
    ) -> Result<(), SecurityStoreError> {
        self.record_page(pull, machine, now_secs)
    }

    /// Prunes rows older than retention (`90d` for `events`, `failed_daily`, `machine_state`; `8d` for `failed_buckets`).
    pub fn prune(&self, now_secs: i64) -> Result<usize, SecurityStoreError> {
        let cutoff = SecurityTime::retention_cutoff(now_secs);
        let cutoff_text = SecurityTime::text(cutoff);
        let cutoff_day = SecurityTime::day(cutoff);
        let bucket_cutoff_text =
            SecurityTime::text(SecurityTime::bucket_retention_cutoff(now_secs));

        let guard = self.conn.lock();
        in_immediate_tx(&guard, |conn| {
            let events =
                conn.execute("DELETE FROM events WHERE time < ?1", params![cutoff_text])?;
            let failed =
                conn.execute("DELETE FROM failed_daily WHERE day < ?1", params![cutoff_day])?;
            let buckets = conn.execute(
                "DELETE FROM failed_buckets WHERE bucket_start < ?1",
                params![bucket_cutoff_text],
            )?;
            let states = conn.execute(
                "DELETE FROM machine_state WHERE last_reported < ?1",
                params![cutoff_text],
            )?;
            Ok(events + failed + buckets + states)
        })
    }
}

fn ingest_event(
    conn: &Connection,
    event: &SecurityHelperEvent,
    machine: &str,
    buckets_oldest: i64,
) -> rusqlite::Result<()> {
    if event.event_type == SecurityEventType::FailedLogin {
        return ingest_failed_login(conn, event, machine, buckets_oldest);
    }
    let time_text = SecurityTime::text(event.time);
    let until_text = event.until.map(SecurityTime::text);
    conn.execute(
        "INSERT INTO events (time, machine, type, user, address, method, detail, until_time, count)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 1)",
        params![
            time_text,
            machine,
            event.event_type.as_str(),
            event.user,
            event.address,
            event.method,
            event.detail,
            until_text,
        ],
    )?;
    Ok(())
}

fn ingest_failed_login(
    conn: &Connection,
    event: &SecurityHelperEvent,
    machine: &str,
    buckets_oldest: i64,
) -> rusqlite::Result<()> {
    let day = SecurityTime::day(event.time);
    let last_seen = SecurityTime::text(event.time);
    let user_sentinel = event.user.as_deref().unwrap_or("");
    let addr_sentinel = event.address.as_deref().unwrap_or("");

    conn.execute(
        "INSERT INTO failed_daily (day, machine, user, address, count, last_seen)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(day, machine, user, address) DO UPDATE SET
           count = count + excluded.count,
           last_seen = MAX(last_seen, excluded.last_seen)",
        params![day, machine, user_sentinel, addr_sentinel, event.count, last_seen],
    )?;
    if event.time >= buckets_oldest {
        let bucket_start = SecurityTime::bucket_start(event.time);
        conn.execute(
            "INSERT INTO failed_buckets (bucket_start, machine, user, address, count, last_seen)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(bucket_start, machine, user, address) DO UPDATE SET
               count = count + excluded.count,
               last_seen = MAX(last_seen, excluded.last_seen)",
            params![
                bucket_start,
                machine,
                user_sentinel,
                addr_sentinel,
                event.count,
                last_seen
            ],
        )?;
    }
    Ok(())
}

fn read_machine_state(row: &rusqlite::Row<'_>) -> rusqlite::Result<SecurityMachineState> {
    let baseline_raw: Option<String> = row.get("baseline_json")?;
    let baseline = baseline_raw
        .as_deref()
        .and_then(|s| serde_json::from_str::<SecurityBaseline>(s).ok())
        .unwrap_or_else(SecurityBaseline::unknown);
    Ok(SecurityMachineState {
        cursor: row.get("cursor")?,
        last_reported: row.get("last_reported")?,
        baseline,
    })
}
