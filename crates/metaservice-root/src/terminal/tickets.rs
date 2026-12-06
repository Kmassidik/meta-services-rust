//! One-time 30-second terminal tickets bound to `(operator, machine, workload)`.

use ms_core::Tokens;
use parking_lot::Mutex;
use std::collections::HashMap;

pub const TICKET_LIFETIME_SECONDS: i64 = 30;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ConsoleKey {
    pub machine: String,
    pub workload: String,
}

impl ConsoleKey {
    pub fn new(machine: impl Into<String>, workload: impl Into<String>) -> Self {
        Self { machine: machine.into(), workload: workload.into() }
    }
}

struct TicketEntry {
    operator_name: String,
    key: ConsoleKey,
    expires_at: i64,
}

pub struct TerminalTickets {
    entries: Mutex<HashMap<String, TicketEntry>>,
}

impl Default for TerminalTickets {
    fn default() -> Self {
        Self::new()
    }
}

impl TerminalTickets {
    pub fn new() -> Self {
        Self { entries: Mutex::new(HashMap::new()) }
    }

    pub fn issue(&self, token: &str, operator_name: &str, key: ConsoleKey, now: i64) {
        let mut map = self.entries.lock();
        map.retain(|_, entry| entry.expires_at > now);
        map.insert(
            Tokens::sha256_hex(token),
            TicketEntry {
                operator_name: operator_name.to_owned(),
                key,
                expires_at: now + TICKET_LIFETIME_SECONDS,
            },
        );
    }

    /// Any redemption attempt burns the ticket, whether it succeeded or not.
    pub fn redeem(&self, token: &str, operator_name: &str, now: i64) -> Option<ConsoleKey> {
        let entry = self.entries.lock().remove(&Tokens::sha256_hex(token))?;
        if entry.expires_at <= now || entry.operator_name != operator_name {
            return None;
        }
        Some(entry.key)
    }
}
