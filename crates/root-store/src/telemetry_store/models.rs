//! Shared domain types, ranges, clock helpers, and errors for Monitor & Office telemetry stores.

use chrono::{Datelike, TimeZone, Utc};
use serde::{Deserialize, Serialize};

/// Seconds per minute (`60`).
pub const SECONDS_PER_MINUTE: i64 = 60;

/// Seconds per hour (`3_600`).
pub const SECONDS_PER_HOUR: i64 = 3_600;

/// Seconds per day (`86_400`).
pub const SECONDS_PER_DAY: i64 = 86_400;

/// Office timezone offset in minutes (`UTC+7` = `420` minutes).
pub const OFFICE_UTC_OFFSET_MINUTES: i64 = 420;

/// Retention days for `net_minutes` and `office_minutes` (`30` days).
pub const NET_KEEP_DAYS: i64 = 30;

/// Retention days for `latency_samples` (`7` days).
pub const LATENCY_KEEP_DAYS: i64 = 7;

/// Maximum daily rows returned for a 30-day window (`31` local days).
pub const MAX_USAGE_DAYS: i64 = 31;

/// Runs `body` inside `BEGIN IMMEDIATE ... COMMIT`, rolling back on error.
pub fn in_immediate_tx<T, E, F>(conn: &rusqlite::Connection, body: F) -> Result<T, E>
where
    E: From<rusqlite::Error>,
    F: FnOnce(&rusqlite::Connection) -> Result<T, E>,
{
    conn.execute_batch("BEGIN IMMEDIATE")?;
    match body(conn) {
        Ok(val) => {
            conn.execute_batch("COMMIT")?;
            Ok(val)
        }
        Err(err) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(err)
        }
    }
}

/// Epoch seconds of local midnight starting the day containing `epoch_secs` (`NetUsageClock.localMidnight`).
pub fn local_midnight(epoch_secs: i64, offset_minutes: i64) -> i64 {
    let offset = offset_minutes * SECONDS_PER_MINUTE;
    (epoch_secs + offset).div_euclid(SECONDS_PER_DAY) * SECONDS_PER_DAY - offset
}

/// Epoch seconds of local midnight starting the first day of the local month containing `epoch_secs`.
pub fn local_month_start(epoch_secs: i64, offset_minutes: i64) -> i64 {
    let local_secs = epoch_secs + offset_minutes * SECONDS_PER_MINUTE;
    let days_into_month = match Utc.timestamp_opt(local_secs, 0) {
        chrono::LocalResult::Single(dt) => i64::from(dt.day()) - 1,
        _ => 0,
    };
    local_midnight(epoch_secs, offset_minutes) - days_into_month * SECONDS_PER_DAY
}

/// Range query parameter for network/office usage (`today`, `month`, `30d`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NetUsageRange {
    #[serde(rename = "today")]
    Today,
    #[serde(rename = "month")]
    Month,
    #[serde(rename = "30d")]
    ThirtyDays,
}

impl NetUsageRange {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Today => "today",
            Self::Month => "month",
            Self::ThirtyDays => "30d",
        }
    }

    pub fn parse(raw: Option<&str>) -> Option<Self> {
        match raw {
            None | Some("today") => Some(Self::Today),
            Some("month") => Some(Self::Month),
            Some("30d") => Some(Self::ThirtyDays),
            Some(_) => None,
        }
    }

    /// Start timestamp in epoch seconds for `now_secs` with `offset_minutes` (defaults to `420` for `UTC+7`).
    pub fn start_secs(self, now_secs: i64, offset_minutes: i64) -> i64 {
        match self {
            Self::Today => local_midnight(now_secs, offset_minutes),
            Self::Month => local_month_start(now_secs, offset_minutes),
            Self::ThirtyDays => now_secs - NET_KEEP_DAYS * SECONDS_PER_DAY,
        }
    }
}

/// Range query parameter for per-machine network series (`24h`, `7d`, `30d`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NetSeriesRange {
    #[serde(rename = "24h")]
    H24,
    #[serde(rename = "7d")]
    D7,
    #[serde(rename = "30d")]
    D30,
}

impl NetSeriesRange {
    pub const MAX_POINTS: usize = 1_000;
    pub const H24_BUCKET_SECONDS: i64 = 120;
    pub const D7_BUCKET_SECONDS: i64 = 900;
    pub const D30_BUCKET_SECONDS: i64 = 3_600;

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::H24 => "24h",
            Self::D7 => "7d",
            Self::D30 => "30d",
        }
    }

    pub fn parse(raw: Option<&str>) -> Option<Self> {
        match raw {
            None | Some("24h") => Some(Self::H24),
            Some("7d") => Some(Self::D7),
            Some("30d") => Some(Self::D30),
            Some(_) => None,
        }
    }

    pub const fn window_seconds(self) -> i64 {
        match self {
            Self::H24 => SECONDS_PER_DAY,
            Self::D7 => 7 * SECONDS_PER_DAY,
            Self::D30 => NET_KEEP_DAYS * SECONDS_PER_DAY,
        }
    }

    pub const fn bucket_seconds(self) -> i64 {
        match self {
            Self::H24 => Self::H24_BUCKET_SECONDS,
            Self::D7 => Self::D7_BUCKET_SECONDS,
            Self::D30 => Self::D30_BUCKET_SECONDS,
        }
    }

    pub const fn start_secs(self, now_secs: i64) -> i64 {
        now_secs - self.window_seconds()
    }
}

/// Range query parameter for latency series (`1h`, `24h`, `7d`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LatencyRange {
    #[serde(rename = "1h")]
    Hour,
    #[serde(rename = "24h")]
    Day,
    #[serde(rename = "7d")]
    Week,
}

impl LatencyRange {
    pub const INTERVAL_SECONDS: i64 = 10;
    pub const DAY_BUCKET_SECONDS: i64 = 90;
    pub const WEEK_BUCKET_SECONDS: i64 = 660;
    pub const MAX_POINTS: usize = 1_000;
    pub const MAX_SAMPLES_PER_READ: usize = 10_000;

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hour => "1h",
            Self::Day => "24h",
            Self::Week => "7d",
        }
    }

    pub fn parse(raw: Option<&str>) -> Option<Self> {
        match raw {
            None | Some("1h") => Some(Self::Hour),
            Some("24h") => Some(Self::Day),
            Some("7d") => Some(Self::Week),
            Some(_) => None,
        }
    }

    pub const fn window_seconds(self) -> i64 {
        match self {
            Self::Hour => SECONDS_PER_HOUR,
            Self::Day => SECONDS_PER_DAY,
            Self::Week => LATENCY_KEEP_DAYS * SECONDS_PER_DAY,
        }
    }

    pub const fn bucket_seconds(self) -> i64 {
        match self {
            Self::Hour => Self::INTERVAL_SECONDS,
            Self::Day => Self::DAY_BUCKET_SECONDS,
            Self::Week => Self::WEEK_BUCKET_SECONDS,
        }
    }
}

/// Network bytes and peak speeds over a window (`NetUsageFigures`).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetUsageFigures {
    pub in_bytes: f64,
    pub out_bytes: f64,
    pub in_peak_bps: f64,
    pub out_peak_bps: f64,
}

impl NetUsageFigures {
    pub const fn new(in_bytes: f64, out_bytes: f64, in_peak_bps: f64, out_peak_bps: f64) -> Self {
        Self {
            in_bytes,
            out_bytes,
            in_peak_bps,
            out_peak_bps,
        }
    }
}

/// One local day of traffic (`NetUsageDay`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetUsageDay {
    pub day_start: i64,
    pub in_bytes: f64,
    pub out_bytes: f64,
    pub in_peak_bps: f64,
    pub out_peak_bps: f64,
}

/// One bucket point in a network series (`NetSeriesPoint`, snake_case JSON).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct NetSeriesPoint {
    pub t: i64,
    pub in_bps: f64,
    pub out_bps: f64,
    pub in_peak_bps: f64,
    pub out_peak_bps: f64,
}

impl NetSeriesPoint {
    pub fn from_bucket(
        start_secs: i64,
        in_bytes: f64,
        out_bytes: f64,
        in_peak_bps: f64,
        out_peak_bps: f64,
        bucket_seconds: i64,
    ) -> Self {
        let width = bucket_seconds.max(1) as f64;
        Self {
            t: start_secs,
            in_bps: in_bytes / width,
            out_bps: out_bytes / width,
            in_peak_bps,
            out_peak_bps,
        }
    }
}

/// Error type for telemetry store operations.
#[derive(Debug, thiserror::Error)]
pub enum TelemetryStoreError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
}
