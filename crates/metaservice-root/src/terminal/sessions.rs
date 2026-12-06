//! Active console slot book: max 1 per `(machine, workload)`, max 4 total, 15m idle, 8h max.

use super::frames::CloseReason;
use super::tickets::{ConsoleKey, TICKET_LIFETIME_SECONDS};
use parking_lot::Mutex;
use std::collections::HashMap;

pub const MAX_PER_VM: usize = 1;
pub const MAX_TOTAL_CONSOLES: usize = 4;
pub const IDLE_TIMEOUT_SECONDS: i64 = 15 * 60;
pub const MAX_DURATION_SECONDS: i64 = 8 * 60 * 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsoleRefusal {
    AlreadyOpen,
    TooMany,
}

struct SessionEntry {
    hold_until: Option<i64>,
    opened_at: Option<i64>,
    last_seen: i64,
    ending: Option<CloseReason>,
}

pub struct TerminalSessions {
    entries: Mutex<HashMap<ConsoleKey, SessionEntry>>,
}

impl Default for TerminalSessions {
    fn default() -> Self {
        Self::new()
    }
}

impl TerminalSessions {
    pub fn new() -> Self {
        Self { entries: Mutex::new(HashMap::new()) }
    }

    /// Holds a slot while the ticket is valid so concurrent requests cannot race the last slot.
    pub fn reserve(&self, key: ConsoleKey, now: i64) -> Result<(), ConsoleRefusal> {
        let mut map = self.entries.lock();
        map.retain(|_, entry| entry.opened_at.is_some() || entry.hold_until.is_some_and(|t| t > now));
        if map.contains_key(&key) {
            return Err(ConsoleRefusal::AlreadyOpen);
        }
        if map.len() >= MAX_TOTAL_CONSOLES {
            return Err(ConsoleRefusal::TooMany);
        }
        map.insert(
            key,
            SessionEntry {
                hold_until: Some(now + TICKET_LIFETIME_SECONDS),
                opened_at: None,
                last_seen: now,
                ending: None,
            },
        );
        Ok(())
    }

    /// Converts a held slot into an open console; returns `false` if the hold expired.
    pub fn open(&self, key: &ConsoleKey, now: i64) -> bool {
        let mut map = self.entries.lock();
        let Some(entry) = map.get_mut(key) else {
            return false;
        };
        if entry.opened_at.is_some() || !entry.hold_until.is_some_and(|t| t > now) {
            return false;
        }
        entry.opened_at = Some(now);
        entry.last_seen = now;
        true
    }

    pub fn touch(&self, key: &ConsoleKey, now: i64) {
        if let Some(entry) = self.entries.lock().get_mut(key) {
            entry.last_seen = now;
        }
    }

    pub fn request_end(&self, key: &ConsoleKey, reason: CloseReason) {
        if let Some(entry) = self.entries.lock().get_mut(key) {
            entry.ending = Some(reason);
        }
    }

    pub fn request_end_machine(&self, machine: &str, reason: CloseReason) {
        let mut map = self.entries.lock();
        for (key, entry) in map.iter_mut() {
            if key.machine == machine {
                entry.ending = Some(reason.clone());
            }
        }
    }

    pub fn end_reason(&self, key: &ConsoleKey, now: i64) -> Option<CloseReason> {
        let map = self.entries.lock();
        let entry = map.get(key)?;
        let opened_at = entry.opened_at?;
        if let Some(ending) = &entry.ending {
            return Some(ending.clone());
        }
        if now - opened_at >= MAX_DURATION_SECONDS {
            return Some(CloseReason::TOO_LONG);
        }
        if now - entry.last_seen >= IDLE_TIMEOUT_SECONDS {
            return Some(CloseReason::IDLE);
        }
        None
    }

    /// Releases the slot and returns how many seconds the console was open (0 if never opened).
    pub fn close(&self, key: &ConsoleKey, now: i64) -> i64 {
        let Some(entry) = self.entries.lock().remove(key) else {
            return 0;
        };
        let Some(opened_at) = entry.opened_at else {
            return 0;
        };
        (now - opened_at).max(0)
    }

    pub fn count(&self) -> usize {
        self.entries.lock().len()
    }
}
