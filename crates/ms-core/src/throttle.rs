//! Per-key fixed-window rate limiter (`MSCore/Throttle.swift`).
//!
//! Thread-safe via `parking_lot::Mutex` and `Arc<dyn Clock>`. Lazily purges expired windows
//! when `windows.len() > max_keys / 2` and fails closed (`false`) when `windows.len() >= max_keys`.

use crate::clock::{Clock, SystemClock};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::Arc;

/// Default maximum distinct tracked keys before failing closed (`10_000`).
pub const DEFAULT_MAX_KEYS: usize = 10_000;

#[derive(Debug, Clone, Copy)]
struct Window {
    count: usize,
    until: f64,
}

/// Counts hits per key inside a fixed window (`Throttle` in Swift).
pub struct Throttle {
    clock: Arc<dyn Clock>,
    max_keys: usize,
    windows: Mutex<HashMap<String, Window>>,
}

impl Throttle {
    /// Creates a `Throttle` with `clock` and `max_keys`.
    pub fn new(clock: Arc<dyn Clock>, max_keys: usize) -> Self {
        Self {
            clock,
            max_keys,
            windows: Mutex::new(HashMap::new()),
        }
    }

    /// Creates a `Throttle` with `clock` and `DEFAULT_MAX_KEYS` (`10_000`).
    pub fn with_clock(clock: Arc<dyn Clock>) -> Self {
        Self::new(clock, DEFAULT_MAX_KEYS)
    }

    /// True while `key` is under `limit` hits in the current `seconds` window. Counts this hit.
    pub fn allow(&self, key: &str, limit: usize, seconds: f64) -> bool {
        let mut windows = self.windows.lock();
        let now = self.clock.now_f64();
        Self::drop_expired(&mut windows, self.max_keys, now);

        if let Some(&window) = windows.get(key) {
            return Self::record_existing_or_reopen(&mut windows, key, limit, seconds, now, window);
        }
        Self::open_new(&mut windows, key, limit, seconds, now, self.max_keys)
    }

    fn record_existing_or_reopen(
        windows: &mut HashMap<String, Window>,
        key: &str,
        limit: usize,
        seconds: f64,
        now: f64,
        mut existing: Window,
    ) -> bool {
        if existing.until <= now {
            return Self::reopen_expired(windows, key, limit, seconds, now);
        }
        if existing.count >= limit {
            return false;
        }
        existing.count += 1;
        windows.insert(key.to_string(), existing);
        true
    }

    fn reopen_expired(
        windows: &mut HashMap<String, Window>,
        key: &str,
        limit: usize,
        seconds: f64,
        now: f64,
    ) -> bool {
        if limit == 0 {
            return false;
        }
        windows.insert(
            key.to_string(),
            Window {
                count: 1,
                until: now + seconds,
            },
        );
        true
    }

    fn open_new(
        windows: &mut HashMap<String, Window>,
        key: &str,
        limit: usize,
        seconds: f64,
        now: f64,
        max_keys: usize,
    ) -> bool {
        if limit == 0 {
            return false;
        }
        if windows.len() >= max_keys {
            return false;
        }
        windows.insert(
            key.to_string(),
            Window {
                count: 1,
                until: now + seconds,
            },
        );
        true
    }

    /// True when `key` has already used up its `limit` in the current window. Does NOT count a hit.
    pub fn is_full(&self, key: &str, limit: usize) -> bool {
        let windows = self.windows.lock();
        let now = self.clock.now_f64();
        let Some(window) = windows.get(key) else {
            return false;
        };
        if window.until <= now {
            return false;
        }
        window.count >= limit
    }

    fn drop_expired(windows: &mut HashMap<String, Window>, max_keys: usize, now: f64) {
        if windows.len() <= max_keys / 2 {
            return;
        }
        windows.retain(|_, window| window.until > now);
    }
}

impl Default for Throttle {
    fn default() -> Self {
        Self::new(Arc::new(SystemClock), DEFAULT_MAX_KEYS)
    }
}
