//! SQLite connection wrapper (`Database`), bound parameters (`SqlValue`), result rows (`Row`),
//! and schema runners (`Migrations` for `root.sqlite3` v36, `SecurityDatabase` for `security.sqlite3` v2).

pub mod migrations;
pub mod security_db;
#[cfg(test)]
mod tests;

pub use migrations::{MigrationStep, Migrations};
pub use security_db::SecurityDatabase;

use parking_lot::ReentrantMutex;
use rusqlite::types::{ToSql, ToSqlOutput, ValueRef};
use rusqlite::{Connection, OpenFlags};
use std::cell::Cell;
use std::collections::HashMap;
use std::fmt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// Busy timeout configured on every SQLite connection (`5000 ms`, matching Swift `Database.busyMilliseconds`).
pub const BUSY_TIMEOUT_MS: u64 = 5_000;

/// Primary SQLite constraint violation result code (`SQLITE_CONSTRAINT = 19`).
pub const SQLITE_CONSTRAINT_CODE: i32 = rusqlite::ffi::SQLITE_CONSTRAINT;

/// Generic SQLite error result code (`SQLITE_ERROR = 1`).
pub const SQLITE_ERROR_CODE: i32 = rusqlite::ffi::SQLITE_ERROR;

const INIT_PRAGMAS: &str = "PRAGMA foreign_keys = ON; PRAGMA journal_mode = WAL;";

/// Bound parameter and decoded column value, matching Swift `SQLValue`.
#[derive(Debug, Clone, PartialEq)]
pub enum SqlValue {
    Int(i64),
    Real(f64),
    Text(String),
    Null,
}

/// Type alias matching Swift's `SQLValue` spelling.
pub type SQLValue = SqlValue;

impl SqlValue {
    /// Constructs a `SqlValue::Text` from any string-like value.
    pub fn text(value: impl Into<String>) -> Self {
        Self::Text(value.into())
    }

    /// Constructs `SqlValue::Text` when `Some`, or `SqlValue::Null` when `None`.
    pub fn opt_text(value: Option<impl Into<String>>) -> Self {
        match value {
            Some(text) => Self::Text(text.into()),
            None => Self::Null,
        }
    }

    /// Constructs `SqlValue::Int` when `Some`, or `SqlValue::Null` when `None`.
    pub fn opt_int(value: Option<i64>) -> Self {
        match value {
            Some(num) => Self::Int(num),
            None => Self::Null,
        }
    }

    /// Constructs `SqlValue::Real` when `Some`, or `SqlValue::Null` when `None`.
    pub fn opt_real(value: Option<f64>) -> Self {
        match value {
            Some(num) => Self::Real(num),
            None => Self::Null,
        }
    }
}

impl ToSql for SqlValue {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        match self {
            Self::Int(num) => Ok(ToSqlOutput::from(*num)),
            Self::Real(num) => Ok(ToSqlOutput::from(*num)),
            Self::Text(text) => Ok(ToSqlOutput::from(text.as_str())),
            Self::Null => Ok(ToSqlOutput::from(rusqlite::types::Null)),
        }
    }
}

/// SQLite error carrying the primary code and human-readable SQLite message (`DatabaseError.swift`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabaseError {
    pub code: i32,
    pub message: String,
}

impl DatabaseError {
    /// Creates a `DatabaseError` with an explicit SQLite result code and message.
    pub fn new(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    /// Creates an application-level `DatabaseError` with `SQLITE_ERROR` (`1`).
    pub fn custom(message: impl Into<String>) -> Self {
        Self::new(SQLITE_ERROR_CODE, message)
    }

    /// Returns `true` when the error represents `SQLITE_CONSTRAINT` (`code == 19`).
    pub fn is_constraint(&self) -> bool {
        self.code == SQLITE_CONSTRAINT_CODE
    }
}

impl fmt::Display for DatabaseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "sqlite {}: {}", self.code, self.message)
    }
}

impl std::error::Error for DatabaseError {}

impl From<rusqlite::Error> for DatabaseError {
    fn from(err: rusqlite::Error) -> Self {
        let rusqlite::Error::SqliteFailure(ffi_err, ref msg) = err else {
            return Self::new(SQLITE_ERROR_CODE, err.to_string());
        };
        let primary = ffi_err.extended_code & 0xFF;
        let code = if primary == SQLITE_CONSTRAINT_CODE {
            SQLITE_CONSTRAINT_CODE
        } else {
            primary
        };
        let message = msg.clone().unwrap_or_else(|| err.to_string());
        Self::new(code, message)
    }
}

impl From<serde_json::Error> for DatabaseError {
    fn from(err: serde_json::Error) -> Self {
        Self::custom(err.to_string())
    }
}

/// One decoded result row keyed by column name (`Row` in `Database.swift`).
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    values: HashMap<String, SqlValue>,
}

impl Row {
    /// Returns the string column or `""` when NULL / absent (`Row.string` in Swift).
    pub fn string(&self, column: &str) -> &str {
        let Some(SqlValue::Text(text)) = self.values.get(column) else {
            return "";
        };
        text.as_str()
    }

    /// Returns an owned `String` for `column` (or `""` when NULL / absent).
    pub fn string_owned(&self, column: &str) -> String {
        self.string(column).to_owned()
    }

    /// Returns `Some(String)` when the column holds `TEXT`, or `None` when NULL / absent.
    pub fn optional_string(&self, column: &str) -> Option<String> {
        let Some(SqlValue::Text(text)) = self.values.get(column) else {
            return None;
        };
        Some(text.clone())
    }

    /// Returns the integer column or `0` when NULL / absent (`Row.int` in Swift).
    pub fn int(&self, column: &str) -> i64 {
        self.optional_int(column).unwrap_or(0)
    }

    /// Returns `Some(i64)` when the column holds `INTEGER`, or `None` when NULL / absent.
    pub fn optional_int(&self, column: &str) -> Option<i64> {
        let Some(SqlValue::Int(num)) = self.values.get(column) else {
            return None;
        };
        Some(*num)
    }

    /// Returns `Some(f64)` when the column holds `REAL` (or `INTEGER`), or `None` when NULL / absent.
    pub fn optional_double(&self, column: &str) -> Option<f64> {
        match self.values.get(column) {
            Some(SqlValue::Real(num)) => Some(*num),
            Some(SqlValue::Int(num)) => Some(*num as f64),
            _ => None,
        }
    }
}

struct Inner {
    conn: Connection,
    tx_depth: Cell<usize>,
}

/// Thread-safe, reentrant SQLite connection handle matching Swift's `Database` (`NSRecursiveLock` + `BEGIN IMMEDIATE`).
///
/// Cloning a `Database` shares the underlying connection so stores can hold `Database` by value
/// and call into sibling stores inside an active `transaction` without deadlocking.
#[derive(Clone)]
pub struct Database {
    inner: Arc<ReentrantMutex<Inner>>,
}

impl fmt::Debug for Database {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Database").finish_non_exhaustive()
    }
}

impl From<&Database> for Database {
    fn from(db: &Database) -> Self {
        db.clone()
    }
}

struct TxGuard<'a> {
    inner: &'a Inner,
    prev_depth: usize,
    savepoint: Option<String>,
    committed: bool,
}

impl Drop for TxGuard<'_> {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        self.inner.tx_depth.set(self.prev_depth);
        match &self.savepoint {
            Some(sp) => {
                let sql = format!("ROLLBACK TO SAVEPOINT {sp}; RELEASE SAVEPOINT {sp};");
                let _ = self.inner.conn.execute_batch(&sql);
            }
            None => {
                let _ = self.inner.conn.execute_batch("ROLLBACK");
            }
        }
    }
}

impl Database {
    /// Opens (creating if needed) a SQLite database with `READ_WRITE | CREATE | FULL_MUTEX`,
    /// 5000ms busy timeout, `foreign_keys = ON`, and `journal_mode = WAL`.
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self, DatabaseError> {
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_FULL_MUTEX;
        let conn = Connection::open_with_flags(path, flags)?;
        conn.busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS))?;
        conn.execute_batch(INIT_PRAGMAS)?;
        Ok(Self {
            inner: Arc::new(ReentrantMutex::new(Inner {
                conn,
                tx_depth: Cell::new(0),
            })),
        })
    }

    /// Alias for [`Database::open`] matching `Database::new(path)`.
    pub fn new<P: AsRef<Path>>(path: P) -> Result<Self, DatabaseError> {
        Self::open(path)
    }

    /// Opens an isolated `:memory:` database with the same pragmas and flags.
    pub fn open_in_memory() -> Result<Self, DatabaseError> {
        Self::open(":memory:")
    }

    /// Runs `f` with reentrant access to the underlying `rusqlite::Connection`.
    pub fn with_conn<T, F>(&self, f: F) -> Result<T, DatabaseError>
    where
        F: FnOnce(&Connection) -> Result<T, DatabaseError>,
    {
        let guard = self.inner.lock();
        f(&guard.conn)
    }

    /// Runs `f` with reentrant access to `rusqlite::Connection` and a caller-chosen error type `E`.
    pub fn try_with_conn<T, E, F>(&self, f: F) -> Result<T, E>
    where
        F: FnOnce(&Connection) -> Result<T, E>,
    {
        let guard = self.inner.lock();
        f(&guard.conn)
    }

    /// Runs `f` inside a `BEGIN IMMEDIATE` transaction (or a nested `SAVEPOINT` if already inside a transaction
    /// on the current thread), committing on `Ok` and rolling back on `Err`.
    pub fn transaction<T, F>(&self, f: F) -> Result<T, DatabaseError>
    where
        F: FnOnce(&Connection) -> Result<T, DatabaseError>,
    {
        self.try_transaction(f)
    }

    /// Runs `f` inside a `BEGIN IMMEDIATE` transaction (or nested `SAVEPOINT`) with custom error type `E`.
    pub fn try_transaction<T, E, F>(&self, f: F) -> Result<T, E>
    where
        E: From<DatabaseError>,
        F: FnOnce(&Connection) -> Result<T, E>,
    {
        let guard = self.inner.lock();
        let prev_depth = guard.tx_depth.get();
        let savepoint = begin_scope(&guard.conn, prev_depth).map_err(E::from)?;
        guard.tx_depth.set(prev_depth + 1);
        let mut tx_guard = TxGuard {
            inner: &guard,
            prev_depth,
            savepoint,
            committed: false,
        };
        let result = f(&guard.conn)?;
        commit_scope(&guard.conn, tx_guard.savepoint.as_deref()).map_err(E::from)?;
        tx_guard.inner.tx_depth.set(prev_depth);
        tx_guard.committed = true;
        Ok(result)
    }

    /// Executes one or more parameterless SQL statements (`Database.exec` in Swift).
    pub fn exec(&self, sql: &str) -> Result<(), DatabaseError> {
        self.with_conn(|conn| {
            conn.execute_batch(sql)?;
            Ok(())
        })
    }

    /// Executes a single parameterized SQL statement and returns the number of changed rows (`Database.execute`).
    pub fn execute(&self, sql: &str, params: &[SqlValue]) -> Result<usize, DatabaseError> {
        self.with_conn(|conn| {
            let changed = conn.execute(sql, rusqlite::params_from_iter(params.iter()))?;
            Ok(changed)
        })
    }

    /// Executes a parameterized query and returns all decoded [`Row`] items (`Database.query`).
    pub fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Row>, DatabaseError> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(sql)?;
            let col_names: Vec<String> = stmt
                .column_names()
                .into_iter()
                .map(str::to_owned)
                .collect();
            let mapped = stmt.query_map(rusqlite::params_from_iter(params.iter()), |row| {
                read_row(row, &col_names)
            })?;
            let mut out = Vec::new();
            for item in mapped {
                out.push(item?);
            }
            Ok(out)
        })
    }
}

fn begin_scope(conn: &Connection, prev_depth: usize) -> Result<Option<String>, DatabaseError> {
    if prev_depth == 0 {
        conn.execute_batch("BEGIN IMMEDIATE")?;
        return Ok(None);
    }
    let sp = format!("ms_sp_{prev_depth}");
    conn.execute_batch(&format!("SAVEPOINT {sp}"))?;
    Ok(Some(sp))
}

fn commit_scope(conn: &Connection, savepoint: Option<&str>) -> Result<(), DatabaseError> {
    match savepoint {
        Some(sp) => conn.execute_batch(&format!("RELEASE SAVEPOINT {sp}"))?,
        None => conn.execute_batch("COMMIT")?,
    }
    Ok(())
}

fn read_row(row: &rusqlite::Row<'_>, col_names: &[String]) -> rusqlite::Result<Row> {
    let mut values = HashMap::with_capacity(col_names.len());
    for (idx, name) in col_names.iter().enumerate() {
        let val = match row.get_ref(idx)? {
            ValueRef::Null => SqlValue::Null,
            ValueRef::Integer(num) => SqlValue::Int(num),
            ValueRef::Real(num) => SqlValue::Real(num),
            ValueRef::Text(bytes) => SqlValue::Text(String::from_utf8_lossy(bytes).into_owned()),
            ValueRef::Blob(_) => SqlValue::Null,
        };
        values.insert(name.clone(), val);
    }
    Ok(Row { values })
}
