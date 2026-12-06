//! Append-only operator and MCP audit log (`Audit/AuditStore.swift`) plus UTC ISO-8601 date formatting.

use crate::db::{Database, DatabaseError, Row, SqlValue};
use chrono::{DateTime, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

const FALLBACK_EPOCH_ISO: &str = "1970-01-01T00:00:00Z";

/// Formats Unix `seconds` as UTC ISO-8601 (`YYYY-MM-DDTHH:MM:SSZ`, matching Swift `Dates.iso`).
pub fn iso_utc(seconds: i64) -> String {
    let chrono::LocalResult::Single(dt) = Utc.timestamp_opt(seconds, 0) else {
        return FALLBACK_EPOCH_ISO.to_owned();
    };
    dt.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// Parses an ISO-8601 timestamp produced by [`iso_utc`] back into Unix epoch seconds.
pub fn parse_iso_utc(text: &str) -> Option<i64> {
    let dt = DateTime::parse_from_rfc3339(text).ok()?;
    Some(dt.timestamp())
}

/// One immutable row read from `audit_log` (`AuditEntry` in `AuditStore.swift`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEntry {
    pub id: i64,
    pub ts: String,
    pub actor: String,
    pub action: String,
    pub target: Option<String>,
    pub detail: String,
}

/// Append-only history of every action. SQLite triggers `audit_no_update` and `audit_no_delete`
/// reject any `UPDATE` or `DELETE` on `audit_log`.
#[derive(Debug, Clone)]
pub struct AuditStore {
    database: Database,
}

impl AuditStore {
    /// Maximum number of audit entries returned per page (`200`).
    pub const MAX_PAGE: i64 = 200;

    /// Creates a new `AuditStore` backed by `database`.
    pub fn new(database: impl Into<Database>) -> Self {
        Self {
            database: database.into(),
        }
    }

    /// Appends one entry to `audit_log`.
    pub fn record(
        &self,
        actor: &str,
        action: &str,
        target: Option<&str>,
        detail: &HashMap<String, String>,
        at: i64,
    ) -> Result<(), DatabaseError> {
        let json = serde_json::to_string(detail)?;
        self.database.execute(
            "INSERT INTO audit_log (ts, actor, action, target, detail) VALUES (?, ?, ?, ?, ?)",
            &[
                SqlValue::Int(at),
                SqlValue::text(actor),
                SqlValue::text(action),
                SqlValue::opt_text(target),
                SqlValue::Text(json),
            ],
        )?;
        Ok(())
    }

    /// Lists entries newest-first. When `before` is `Some(id)`, only entries with `id < before` are returned.
    pub fn list(&self, limit: i64, before: Option<i64>) -> Result<Vec<AuditEntry>, DatabaseError> {
        let size = limit.clamp(1, Self::MAX_PAGE);
        let cursor = before.unwrap_or(i64::MAX);
        let rows = self.database.query(
            "SELECT id, ts, actor, action, target, detail FROM audit_log WHERE id < ? ORDER BY id DESC LIMIT ?",
            &[SqlValue::Int(cursor), SqlValue::Int(size)],
        )?;
        Ok(rows.iter().map(entry_from_row).collect())
    }
}

pub(crate) fn entry_from_row(row: &Row) -> AuditEntry {
    AuditEntry {
        id: row.int("id"),
        ts: iso_utc(row.int("ts")),
        actor: row.string_owned("actor"),
        action: row.string_owned("action"),
        target: row.optional_string("target"),
        detail: row.string_owned("detail"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Migrations;

    const NOW: i64 = 1_800_000_000;

    fn setup() -> (Database, AuditStore) {
        let db = Database::open_in_memory().expect("open in-memory db");
        Migrations::migrate(&db).expect("migrate db");
        let store = AuditStore::new(&db);
        (db, store)
    }

    #[test]
    fn audit_log_is_append_only() {
        let (db, audit) = setup();
        let detail = HashMap::from([("k".to_owned(), "v".to_owned())]);
        audit
            .record("kurnia", "test", Some("x"), &detail, NOW)
            .expect("record audit");

        let update_err = db
            .execute("UPDATE audit_log SET actor = 'evil'", &[])
            .expect_err("update must fail");
        assert!(update_err.message.contains("audit log is append only"));

        let delete_err = db
            .execute("DELETE FROM audit_log", &[])
            .expect_err("delete must fail");
        assert!(delete_err.message.contains("audit log is append only"));

        let entries = audit.list(10, None).expect("list audit");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].actor, "kurnia");
        assert_eq!(entries[0].target.as_deref(), Some("x"));
    }

    #[test]
    fn audit_paging_and_null_target_encoding() {
        let (_db, audit) = setup();
        let empty = HashMap::new();
        for index in 0..5 {
            audit
                .record("a", &format!("n{index}"), None, &empty, NOW)
                .expect("record entry");
        }
        let page = audit.list(2, None).expect("first page");
        let actions: Vec<&str> = page.iter().map(|e| e.action.as_str()).collect();
        assert_eq!(actions, vec!["n4", "n3"]);

        let next = audit.list(2, Some(page[1].id)).expect("second page");
        let next_actions: Vec<&str> = next.iter().map(|e| e.action.as_str()).collect();
        assert_eq!(next_actions, vec!["n2", "n1"]);

        assert_eq!(audit.list(10_000, None).expect("clamped").len(), 5);
        assert_eq!(audit.list(0, None).expect("min 1").len(), 1);

        let json = serde_json::to_string(&page[0]).expect("serialize entry");
        assert!(json.contains("\"target\":null"));
    }
}
