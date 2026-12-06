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
