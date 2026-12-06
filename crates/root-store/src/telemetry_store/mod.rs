//! Monitor & Office Telemetry SQLite stores: `LatencyStore`, `NetMinuteStore`, and `OfficeMinuteStore`.

pub mod latency_store;
pub mod models;
pub mod net_minute_store;
pub mod office_minute_store;

pub use latency_store::{LatencyPoint, LatencySample, LatencySeries, LatencyStore, LatencySummary};
pub use models::{
    local_midnight, local_month_start, LatencyRange, NetSeriesPoint, NetSeriesRange, NetUsageDay,
    NetUsageFigures, NetUsageRange, TelemetryStoreError, LATENCY_KEEP_DAYS, MAX_USAGE_DAYS,
    NET_KEEP_DAYS, OFFICE_UTC_OFFSET_MINUTES, SECONDS_PER_DAY, SECONDS_PER_HOUR,
    SECONDS_PER_MINUTE,
};
pub use net_minute_store::{NetMinute, NetMinuteStore};
pub use office_minute_store::{OfficeMinute, OfficeMinuteStore};

use parking_lot::Mutex;
use rusqlite::{Connection, OpenFlags};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

const BUSY_TIMEOUT_MS: u64 = 5_000;

/// Opens a `rusqlite::Connection` wrapped in `Arc<Mutex<_>>` for telemetry and security notifier stores.
pub fn open_conn(path: &Path) -> Result<Arc<Mutex<Connection>>, TelemetryStoreError> {
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_CREATE
        | OpenFlags::SQLITE_OPEN_FULL_MUTEX;
    let conn = Connection::open_with_flags(path, flags)?;
    conn.busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS))?;
    conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA journal_mode = WAL;")?;
    Ok(Arc::new(Mutex::new(conn)))
}
