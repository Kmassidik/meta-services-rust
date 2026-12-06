//! Domain types, UTC bucket/day time helpers, query validation, and schema constants for `security.sqlite3`.

use chrono::{DateTime, TimeZone, Utc};
use serde::{Deserialize, Serialize};

/// Filename of the separate security database (`SecurityDatabase.fileName`).
pub const SECURITY_DB_FILENAME: &str = "security.sqlite3";

/// Latest schema version in `security.sqlite3`.
pub const SECURITY_SCHEMA_VERSION: i64 = 2;

/// Retention days for `events`, `failed_daily`, and `machine_state` (`90` days).
pub const RETENTION_DAYS: i64 = 90;

/// Retention days for `failed_buckets` (`8` days).
pub const BUCKET_RETENTION_DAYS: i64 = 8;

/// Length of a failed-login bucket in minutes (`10` minutes).
pub const BUCKET_MINUTES: i64 = 10;

/// Future clock slack before clamping to `now` (`86_400` seconds).
pub const FUTURE_SLACK_SECONDS: i64 = 86_400;

/// Retention run cadence (`6 * 3_600` seconds).
pub const RETENTION_EVERY_SECONDS: i64 = 6 * 3_600;

/// Seconds per day (`86_400`).
pub const SECONDS_PER_DAY: i64 = 86_400;

/// Seconds per minute (`60`).
pub const SECONDS_PER_MINUTE: i64 = 60;

/// Top users/addresses limit (`8`).
pub const TOP_ROWS_LIMIT: usize = 8;

/// Maximum rows scanned for active bans (`500`).
pub const MAX_BLOCKED_ROWS: usize = 500;

/// Maximum `page_size` on `events_page` (`100`).
pub const MAX_EVENTS_PAGE_SIZE: usize = 100;

/// Default `page_size` on `events_page` (`25`).
pub const DEFAULT_EVENTS_PAGE_SIZE: usize = 25;

const FALLBACK_ISO: &str = "1970-01-01T00:00:00Z";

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

/// Time formatting and bucket helpers matching `SecurityTime.swift`.
pub struct SecurityTime;

impl SecurityTime {
    /// Formats Unix epoch seconds as UTC text (`YYYY-MM-DDTHH:MM:SSZ`).
    pub fn text(epoch_secs: i64) -> String {
        let chrono::LocalResult::Single(dt) = Utc.timestamp_opt(epoch_secs, 0) else {
            return FALLBACK_ISO.to_string();
        };
        dt.format("%Y-%m-%dT%H:%M:%SZ").to_string()
    }

    /// UTC calendar day (`YYYY-MM-DD`) of `epoch_secs`.
    pub fn day(epoch_secs: i64) -> String {
        Self::text(epoch_secs).chars().take(10).collect()
    }

    /// Start of the 10-minute UTC bucket containing `epoch_secs` (`YYYY-MM-DDTHH:MM:00Z`).
    pub fn bucket_start(epoch_secs: i64) -> String {
        let width = BUCKET_MINUTES * SECONDS_PER_MINUTE;
        let floored = epoch_secs.div_euclid(width) * width;
        Self::text(floored)
    }

    /// First 10-minute UTC bucket start strictly after `epoch_secs`.
    pub fn bucket_start_after(epoch_secs: i64) -> String {
        let width = BUCKET_MINUTES * SECONDS_PER_MINUTE;
        let next = epoch_secs.div_euclid(width) * width + width;
        Self::text(next)
    }

    /// Parses an ISO-8601 / RFC-3339 timestamp (with or without fractional seconds and timezone) into epoch seconds.
    pub fn parse(text: &str) -> Option<i64> {
        let dt = DateTime::parse_from_rfc3339(text).ok()?;
        Some(dt.timestamp())
    }

    /// Parses and clamps timestamps further than `24h` in the future to `now_secs`.
    pub fn normalized(text: &str, now_secs: i64) -> Option<i64> {
        let ts = Self::parse(text)?;
        if ts - now_secs > FUTURE_SLACK_SECONDS {
            return Some(now_secs);
        }
        Some(ts)
    }

    /// 90-day retention cutoff in epoch seconds.
    pub const fn retention_cutoff(now_secs: i64) -> i64 {
        now_secs - RETENTION_DAYS * SECONDS_PER_DAY
    }

    /// 8-day bucket retention cutoff in epoch seconds.
    pub const fn bucket_retention_cutoff(now_secs: i64) -> i64 {
        now_secs - BUCKET_RETENTION_DAYS * SECONDS_PER_DAY
    }

    /// True when retention has never run or at least `6h` have elapsed since `last_run`.
    pub const fn retention_due(last_run_secs: Option<i64>, now_secs: i64) -> bool {
        let Some(last) = last_run_secs else {
            return true;
        };
        now_secs - last >= RETENTION_EVERY_SECONDS
    }
}

/// Source slot window in `failed_slots` (`SecurityWindow`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecurityWindow {
    Days { from: String },
    Buckets { from: String },
}

impl SecurityWindow {
    pub fn bound(&self) -> (&'static str, &str) {
        match self {
            Self::Days { from } => ("days", from.as_str()),
            Self::Buckets { from } => ("buckets", from.as_str()),
        }
    }
}

/// Security range selector (`1h`, `6h`, `12h`, `24h`, `7d`, `30d`, `90d`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SecurityRange {
    #[serde(rename = "1h")]
    Hour,
    #[serde(rename = "6h")]
    SixHours,
    #[serde(rename = "12h")]
    TwelveHours,
    #[serde(rename = "24h")]
    Day,
    #[serde(rename = "7d")]
    Week,
    #[serde(rename = "30d")]
    Month,
    #[serde(rename = "90d")]
    Quarter,
}

impl Default for SecurityRange {
    fn default() -> Self {
        Self::Week
    }
}

impl SecurityRange {
    pub const ALL: [Self; 7] = [
        Self::Hour,
        Self::SixHours,
        Self::TwelveHours,
        Self::Day,
        Self::Week,
        Self::Month,
        Self::Quarter,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hour => "1h",
            Self::SixHours => "6h",
            Self::TwelveHours => "12h",
            Self::Day => "24h",
            Self::Week => "7d",
            Self::Month => "30d",
            Self::Quarter => "90d",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "1h" => Some(Self::Hour),
            "6h" => Some(Self::SixHours),
            "12h" => Some(Self::TwelveHours),
            "24h" => Some(Self::Day),
            "7d" => Some(Self::Week),
            "30d" => Some(Self::Month),
            "90d" => Some(Self::Quarter),
            _ => None,
        }
    }

    pub const fn seconds(self) -> i64 {
        match self {
            Self::Hour => 3_600,
            Self::SixHours => 6 * 3_600,
            Self::TwelveHours => 12 * 3_600,
            Self::Day => SECONDS_PER_DAY,
            Self::Week => 7 * SECONDS_PER_DAY,
            Self::Month => 30 * SECONDS_PER_DAY,
            Self::Quarter => 90 * SECONDS_PER_DAY,
        }
    }

    pub const fn uses_buckets(self) -> bool {
        self.seconds() <= SECONDS_PER_DAY
    }

    pub const fn start_secs(self, now_secs: i64) -> i64 {
        now_secs - self.seconds()
    }

    pub fn first_day(self, now_secs: i64) -> String {
        SecurityTime::day(self.start_secs(now_secs))
    }

    pub fn window(self, now_secs: i64) -> SecurityWindow {
        if self.uses_buckets() {
            SecurityWindow::Buckets {
                from: SecurityTime::bucket_start_after(self.start_secs(now_secs)),
            }
        } else {
            SecurityWindow::Days {
                from: self.first_day(now_secs),
            }
        }
    }
}

/// Security event types (`SecurityEventType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecurityEventType {
    FailedLogin,
    Login,
    Blocked,
    Unblocked,
}

impl SecurityEventType {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FailedLogin => "failed_login",
            Self::Login => "login",
            Self::Blocked => "blocked",
            Self::Unblocked => "unblocked",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "failed_login" => Some(Self::FailedLogin),
            "login" => Some(Self::Login),
            "blocked" => Some(Self::Blocked),
            "unblocked" => Some(Self::Unblocked),
            _ => None,
        }
    }
}

/// Machine baseline security settings (`SecurityBaseline.swift`, serializing explicit nulls).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityBaseline {
    pub password_login: Option<bool>,
    pub ban_tool: Option<String>,
    pub firewall: Option<bool>,
    pub auto_updates: Option<bool>,
    pub starts_after_reboot: Option<bool>,
    pub pending_updates: Option<i64>,
}

impl SecurityBaseline {
    pub const fn unknown() -> Self {
        Self {
            password_login: None,
            ban_tool: None,
            firewall: None,
            auto_updates: None,
            starts_after_reboot: None,
            pending_updates: None,
        }
    }
}

/// Stored machine cursor & baseline state (`SecurityMachineState`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityMachineState {
    pub cursor: Option<String>,
    pub last_reported: Option<String>,
    pub baseline: SecurityBaseline,
}

/// One cleaned helper event ready to ingest (`SecurityHelperEvent`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecurityHelperEvent {
    pub time: i64,
    pub event_type: SecurityEventType,
    pub user: Option<String>,
    pub address: Option<String>,
    pub method: Option<String>,
    pub count: i64,
    pub until: Option<i64>,
    pub detail: Option<String>,
}

/// One page pulled from a machine helper (`SecurityPull`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecurityPull {
    pub cursor: String,
    pub reset: bool,
    pub events: Vec<SecurityHelperEvent>,
    pub baseline: SecurityBaseline,
    pub received: usize,
    pub dropped: usize,
}

/// Query filter for `SecurityStore::events_page` (`SecurityQuery`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecurityQuery {
    pub range: SecurityRange,
    pub machine: String,
    pub event_type: Option<SecurityEventType>,
    pub text: String,
    pub page: usize,
    pub page_size: usize,
}

impl Default for SecurityQuery {
    fn default() -> Self {
        Self {
            range: SecurityRange::Week,
            machine: String::new(),
            event_type: None,
            text: String::new(),
            page: 1,
            page_size: DEFAULT_EVENTS_PAGE_SIZE,
        }
    }
}

impl SecurityQuery {
    pub fn clamped_page_size(&self) -> usize {
        self.page_size.clamp(1, MAX_EVENTS_PAGE_SIZE)
    }

    pub fn offset(&self) -> usize {
        self.page.saturating_sub(1) * self.clamped_page_size()
    }
}

/// Error type for security store operations.
#[derive(Debug, thiserror::Error)]
pub enum SecurityStoreError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
}
