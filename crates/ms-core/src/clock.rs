//! Time abstraction and ISO-8601 UTC formatting.

use chrono::{TimeZone, Utc};
use parking_lot::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

/// Default start epoch used by `ManualClock::default()` (matches Swift `FixedClock`).
pub const DEFAULT_MANUAL_CLOCK_EPOCH: f64 = 1_800_000_000.0;

/// Seconds per non-leap year fallback floor when formatting out-of-range timestamps.
const FALLBACK_EPOCH_STRING: &str = "1970-01-01T00:00:00Z";

/// Time source abstraction so tests can control time deterministically.
pub trait Clock: Send + Sync {
    /// Current Unix timestamp in whole seconds.
    fn now_secs(&self) -> i64 {
        self.now_f64().floor() as i64
    }

    /// Current Unix timestamp in fractional seconds.
    fn now_f64(&self) -> f64;
}

/// Real wall-clock time backed by `SystemTime::now()`.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl SystemClock {
    /// Creates a new `SystemClock`.
    pub fn new() -> Self {
        Self
    }
}

impl Clock for SystemClock {
    fn now_secs(&self) -> i64 {
        match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(duration) => duration.as_secs() as i64,
            Err(err) => -(err.duration().as_secs() as i64),
        }
    }

    fn now_f64(&self) -> f64 {
        match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(duration) => duration.as_secs_f64(),
            Err(err) => -err.duration().as_secs_f64(),
        }
    }
}

/// Deterministic, thread-safe clock for tests (equivalent to Swift `FixedClock`).
pub struct ManualClock {
    current: Mutex<f64>,
}

/// Alias matching Swift `FixedClock`.
pub type FixedClock = ManualClock;

impl ManualClock {
    /// Creates a `ManualClock` pinned at `start_epoch_secs`.
    pub fn new(start_epoch_secs: f64) -> Self {
        Self {
            current: Mutex::new(start_epoch_secs),
        }
    }

    /// Creates a `ManualClock` pinned at whole `start_epoch_secs`.
    pub fn from_secs(start_epoch_secs: i64) -> Self {
        Self::new(start_epoch_secs as f64)
    }

    /// Advances the clock by `seconds` (may be negative or fractional).
    pub fn advance(&self, seconds: f64) {
        let mut guard = self.current.lock();
        *guard += seconds;
    }

    /// Sets the clock to an exact timestamp in seconds.
    pub fn set(&self, epoch_secs: f64) {
        let mut guard = self.current.lock();
        *guard = epoch_secs;
    }
}

impl Default for ManualClock {
    fn default() -> Self {
        Self::new(DEFAULT_MANUAL_CLOCK_EPOCH)
    }
}

impl Clock for ManualClock {
    fn now_f64(&self) -> f64 {
        *self.current.lock()
    }
}

/// Formats Unix `epoch_secs` as ISO-8601 UTC (`YYYY-MM-DDTHH:MM:SSZ`, zero fractional seconds).
pub fn iso8601_utc(epoch_secs: i64) -> String {
    let chrono::LocalResult::Single(dt) = Utc.timestamp_opt(epoch_secs, 0) else {
        return FALLBACK_EPOCH_STRING.to_string();
    };
    dt.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}
