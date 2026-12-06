//! Security database (`security.sqlite3`, schema v2) sitting beside `root.sqlite3`
//! (`Security/SecurityDatabase.swift`).

use crate::db::{Database, DatabaseError, MigrationStep, Migrations};
use std::path::{Path, PathBuf};

/// Opens and migrates `security.sqlite3`, which keeps its own connection and `schema_version` table.
pub struct SecurityDatabase;

const SECURITY_STEPS: &[MigrationStep] = &[
    MigrationStep {
        version: 1,
        sql: r#"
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
        "#,
    },
    MigrationStep {
        version: 2,
        sql: r#"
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
        "#,
    },
];

impl SecurityDatabase {
    /// File name of the security database (`"security.sqlite3"`).
    pub const FILE_NAME: &'static str = "security.sqlite3";

    /// Latest schema version of `security.sqlite3` (`2`).
    pub const LATEST: i64 = 2;

    /// Returns the path of `security.sqlite3` in the same directory as `main_db_path`.
    pub fn path_besides<P: AsRef<Path>>(main_db_path: P) -> PathBuf {
        let main_path = main_db_path.as_ref();
        match main_path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent.join(Self::FILE_NAME),
            _ => PathBuf::from(Self::FILE_NAME),
        }
    }

    /// Opens (creating when needed) and migrates `security.sqlite3` at `path`.
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Database, DatabaseError> {
        let database = Database::open(path)?;
        Self::migrate(&database)?;
        Ok(database)
    }

    /// Opens an isolated `:memory:` security database and runs steps `1..=2`.
    pub fn open_in_memory() -> Result<Database, DatabaseError> {
        let database = Database::open_in_memory()?;
        Self::migrate(&database)?;
        Ok(database)
    }

    /// Runs `security.sqlite3` migrations (`1..=2`) on `database`.
    pub fn migrate(database: &Database) -> Result<(), DatabaseError> {
        Migrations::run(SECURITY_STEPS, database)
    }

    /// Returns all numbered migration steps for `security.sqlite3`.
    pub fn steps() -> &'static [MigrationStep] {
        SECURITY_STEPS
    }
}
