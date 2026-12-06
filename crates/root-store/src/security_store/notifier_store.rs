//! `SecurityNotifierStore`: daily rate-limited security notifications in `root.sqlite3`
//! (`security_notified` + `notifications` for user `"luca"` with `command_id = "sec-<machine>-<key>-<day>"`).

use parking_lot::Mutex;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::sync::Arc;

use super::models::{
    in_immediate_tx, SecurityEventType, SecurityHelperEvent, SecurityStoreError, SecurityTime,
};

/// Operator user who receives security notifications (`DatabaseSecurityNotifier.recipient`).
pub const SECURITY_NOTIFY_RECIPIENT: &str = "luca";

/// Notification `kind` written to `notifications` for security alerts.
pub const SECURITY_NOTIFY_KIND: &str = "security";

/// Hourly failed-login count threshold (`SecurityRules.hourlyThreshold`).
pub const SECURITY_HOURLY_THRESHOLD: i64 = 20;

/// Evaluated security alert candidate (`SecurityRules.evaluate`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityAlert {
    pub key: String,
    pub title: String,
    pub detail: String,
}

/// Evaluates security alert rules over a pulled batch (`SecurityNotifier.swift` -> `SecurityRules.evaluate`).
pub fn evaluate_security_alerts(
    machine: &str,
    events: &[SecurityHelperEvent],
    threshold_crossed: bool,
) -> Vec<SecurityAlert> {
    let mut out = Vec::new();
    let failed: Vec<&SecurityHelperEvent> = events
        .iter()
        .filter(|e| e.event_type == SecurityEventType::FailedLogin)
        .collect();

    for ban in events
        .iter()
        .filter(|e| e.event_type == SecurityEventType::Blocked)
    {
        let addr = ban.address.as_deref().unwrap_or("?");
        out.push(SecurityAlert {
            key: format!("ban-{addr}"),
            title: format!("Attacker banned on {machine}"),
            detail: format!("{addr} was banned after {} failed logins.", ban.count),
        });
    }

    for login in events
        .iter()
        .filter(|e| e.event_type == SecurityEventType::Login && e.method.as_deref() == Some("password"))
    {
        let user = login.user.as_deref().unwrap_or("?");
        let addr = login.address.as_deref().unwrap_or("?");
        out.push(SecurityAlert {
            key: format!("pwlogin-{user}-{addr}"),
            title: format!("PASSWORD LOGIN on {machine}"),
            detail: format!(
                "{user} logged in by password from {addr}. This should never happen."
            ),
        });
    }

    if threshold_crossed {
        let hour_failed: i64 = failed.iter().map(|e| e.count).sum();
        out.push(SecurityAlert {
            key: "threshold".to_string(),
            title: format!("Attack rate high on {machine}"),
            detail: format!(
                "{hour_failed} failed logins in the last hour (limit {SECURITY_HOURLY_THRESHOLD})."
            ),
        });
    }

    let unique_addresses: BTreeSet<&str> = failed
        .iter()
        .filter_map(|e| e.address.as_deref())
        .collect();
    for address in unique_addresses {
        let addr_total: i64 = failed
            .iter()
            .filter(|e| e.address.as_deref() == Some(address))
            .map(|e| e.count)
            .sum();
        out.push(SecurityAlert {
            key: format!("newip-{address}"),
            title: format!("New attacker on {machine}"),
            detail: format!(
                "{address} failed {addr_total} logins. Consider adding it to the router blocklist."
            ),
        });
    }

    out
}

/// SQLite store operating on `root.sqlite3` (`security_notified` + `notifications`) (`DatabaseSecurityNotifier`).
#[derive(Clone)]
pub struct SecurityNotifierStore {
    conn: Arc<Mutex<Connection>>,
}

impl SecurityNotifierStore {
    /// Wraps a shared `root.sqlite3` connection.
    pub fn from_conn(conn: Arc<Mutex<Connection>>) -> Self {
        Self { conn }
    }

    /// Alias for `from_conn`.
    pub fn new(conn: Arc<Mutex<Connection>>) -> Self {
        Self::from_conn(conn)
    }

    /// Formats the synthetic `notifications.command_id` (`sec-<machine>-<key>-<day>`).
    pub fn synthetic_command_id(machine: &str, key: &str, day: &str) -> String {
        format!("sec-{machine}-{key}-{day}")
    }

    /// Sends one security notification for `"luca"`, daily-rate-limited per `(machine, key, day)`.
    /// Returns `true` when inserted, or `false` when already sent on the same UTC day.
    pub fn send(
        &self,
        machine: &str,
        key: &str,
        title: &str,
        detail: &str,
        now_secs: i64,
    ) -> Result<bool, SecurityStoreError> {
        let day = SecurityTime::day(now_secs);
        let command_id = Self::synthetic_command_id(machine, key, &day);
        let guard = self.conn.lock();
        in_immediate_tx(&guard, |conn| {
            let inserted = conn.execute(
                "INSERT OR IGNORE INTO security_notified (machine, notify_key, day)
                 VALUES (?1, ?2, ?3)",
                params![machine, key, day],
            )?;
            if inserted == 0 {
                return Ok(false);
            }
            conn.execute(
                "INSERT OR IGNORE INTO notifications
                 (user, kind, title, detail, command_id, machine_id, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    SECURITY_NOTIFY_RECIPIENT,
                    SECURITY_NOTIFY_KIND,
                    title,
                    detail,
                    command_id,
                    machine,
                    now_secs,
                ],
            )?;
            Ok(true)
        })
    }

    /// Evaluates `SecurityRules` on `events` and sends all qualifying notifications.
    /// Returns how many new notifications were written.
    pub fn evaluate_and_send(
        &self,
        machine: &str,
        events: &[SecurityHelperEvent],
        threshold_crossed: bool,
        now_secs: i64,
    ) -> Result<usize, SecurityStoreError> {
        let alerts = evaluate_security_alerts(machine, events, threshold_crossed);
        let mut sent_count = 0;
        for alert in alerts {
            if self.send(machine, &alert.key, &alert.title, &alert.detail, now_secs)? {
                sent_count += 1;
            }
        }
        Ok(sent_count)
    }
}
