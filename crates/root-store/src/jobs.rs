//! Job rules (`JobState`, `JobSteps`, `JobLimits`, `JobNotice`) and per-user notification store
//! (`Jobs/NotificationStore.swift` + `RootCore/Jobs/JobRules.swift` + `JobNotice.swift`).

use crate::audit::iso_utc;
use crate::commands::CommandRow;
use crate::db::{Database, DatabaseError, Row, SqlValue};
use serde::{Deserialize, Serialize};

const SECONDS_PER_MINUTE: i64 = 60;
const SECONDS_PER_DAY: i64 = 86_400;

/// Job lifecycle states (`JobState` in `JobRules.swift`).
pub struct JobState;

impl JobState {
    pub const QUEUED: &'static str = "queued";
    pub const RUNNING: &'static str = "running";
    pub const SUCCEEDED: &'static str = "succeeded";
    pub const FAILED: &'static str = "failed";
    pub const TIMED_OUT: &'static str = "timed_out";
    pub const LOST_CONTACT: &'static str = "lost_contact";

    /// Returns `true` when `state` is one of the 4 terminal states.
    pub fn is_final(state: &str) -> bool {
        matches!(
            state,
            Self::SUCCEEDED | Self::FAILED | Self::TIMED_OUT | Self::LOST_CONTACT
        )
    }
}

/// Fixed safe progress step labels a running job may report (`JobSteps` in `JobRules.swift`).
pub struct JobSteps;

impl JobSteps {
    pub const CHECKING: &'static str = "Checking the machine";
    pub const STOPPING: &'static str = "Stopping the machine";
    pub const BACKING_UP: &'static str =
        "Backing up (this can take several minutes for big disks)";
    pub const DELETING: &'static str = "Deleting";
    pub const CREATING: &'static str = "Creating the machine";
    pub const DONE: &'static str = "Done";

    /// Returns `true` only when `step` is one of the fixed known step labels.
    pub fn is_known(step: &str) -> bool {
        matches!(
            step,
            Self::CHECKING
                | Self::STOPPING
                | Self::BACKING_UP
                | Self::DELETING
                | Self::CREATING
                | Self::DONE
        )
    }
}

/// Per-job-type timeout limits in seconds (`JobLimits` in `JobRules.swift`).
pub struct JobLimits;

impl JobLimits {
    pub const DELETE_SECONDS: i64 = 30 * SECONDS_PER_MINUTE;
    pub const CREATE_SECONDS: i64 = 20 * SECONDS_PER_MINUTE;
    pub const UPDATE_HELPER_SECONDS: i64 = 5 * SECONDS_PER_MINUTE;
    pub const GIVE_UP_AFTER_SECONDS: i64 = 30 * SECONDS_PER_MINUTE;

    /// Timeout in seconds for `job_type`.
    pub fn seconds_for_type(job_type: &str) -> i64 {
        match job_type {
            "delete" => Self::DELETE_SECONDS,
            "create" => Self::CREATE_SECONDS,
            "helper_update" => Self::UPDATE_HELPER_SECONDS,
            _ => Self::GIVE_UP_AFTER_SECONDS,
        }
    }
}

/// Sanitized user-facing notification text produced when a job reaches a final state (`JobNotice.swift`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobNotice {
    pub kind: String,
    pub title: String,
    pub detail: String,
}

impl JobNotice {
    pub const MAX_NAME_CHARS: usize = 40;
    pub const MAX_TITLE_CHARS: usize = 80;
    pub const MAX_DETAIL_CHARS: usize = 200;

    /// Notification kind for a terminal job state, or `None` if `state` is non-final.
    pub fn kind_for_state(state: &str) -> Option<&'static str> {
        match state {
            JobState::SUCCEEDED => Some("job_succeeded"),
            JobState::FAILED => Some("job_failed"),
            JobState::TIMED_OUT => Some("job_timed_out"),
            JobState::LOST_CONTACT => Some("job_lost_contact"),
            _ => None,
        }
    }

    /// Builds a `JobNotice` for a finished job (`None` if `state` is not final).
    pub fn make(
        job_type: &str,
        state: &str,
        machine: &str,
        workload: Option<&str>,
        minutes: i64,
    ) -> Option<Self> {
        let kind = Self::kind_for_state(state)?;
        let label = label_for_type(job_type);
        let target = match workload {
            Some(wl) => format!("{} on {}", Self::clean(wl), Self::clean(machine)),
            None => Self::clean(machine),
        };
        let (title, detail) = notice_sentences(label, &target, state, minutes);
        Some(Self {
            kind: kind.to_owned(),
            title: truncate_chars(&title, Self::MAX_TITLE_CHARS),
            detail: truncate_chars(&detail, Self::MAX_DETAIL_CHARS),
        })
    }

    /// Strips control/newline characters, trims whitespace, and caps at 40 chars.
    pub fn clean(text: &str) -> String {
        let plain: String = text
            .chars()
            .filter(|ch| !ch.is_control() && !matches!(ch, '\u{2028}' | '\u{2029}'))
            .collect();
        truncate_chars(plain.trim(), Self::MAX_NAME_CHARS)
    }
}

fn label_for_type(job_type: &str) -> &'static str {
    match job_type {
        "create" => "Create VM",
        "delete" => "Delete VM",
        "start" => "Start VM",
        "stop" => "Stop VM",
        "bundle_install" => "Install chat",
        "bundle_uninstall" => "Remove chat",
        "restart" => "Restart service",
        _ => "Job",
    }
}

fn notice_sentences(label: &str, target: &str, state: &str, minutes: i64) -> (String, String) {
    match state {
        JobState::SUCCEEDED => (
            format!("{label} finished"),
            format!("{label} for {target} finished."),
        ),
        JobState::FAILED => (
            format!("{label} failed"),
            format!("{label} for {target} did not finish. Open the job to see why, then try again."),
        ),
        JobState::TIMED_OUT => (
            format!("{label} took too long"),
            format!("{label} for {target} ran longer than {minutes} minutes. The machine may still be working: check it before trying again."),
        ),
        _ => (
            format!("{label}: lost contact"),
            format!("The machine stopped answering during {label} for {target}. It may still be working: check it before trying again."),
        ),
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

/// One notification row encoded in snake_case (`NotificationRow` in `NotificationStore.swift`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationRow {
    pub id: i64,
    pub kind: String,
    pub title: String,
    pub detail: String,
    pub command_id: String,
    pub machine: String,
    pub workload_id: Option<String>,
    pub created_at: String,
    pub read_at: Option<String>,
}

/// One paged response from [`NotificationStore::page`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationPage {
    pub rows: Vec<NotificationRow>,
    pub total: i64,
    pub unread_count: i64,
}

/// Per-user notification store (`Jobs/NotificationStore.swift`).
#[derive(Debug, Clone)]
pub struct NotificationStore {
    database: Database,
}

impl NotificationStore {
    pub const RETENTION_DAYS: i64 = 30;
    pub const MAX_IDS_PER_MARK: usize = 100;
    pub const MAX_PAGE_SIZE: i64 = 100;

    /// Creates a `NotificationStore` backed by `database`.
    pub fn new(database: impl Into<Database>) -> Self {
        Self {
            database: database.into(),
        }
    }

    /// Inserts at most one notification for `command` (`INSERT OR IGNORE` on unique `command_id`).
    pub fn add(&self, command: &CommandRow, now: i64) -> Result<(), DatabaseError> {
        if command.actor.is_empty() {
            return Ok(());
        }
        let minutes = JobLimits::seconds_for_type(&command.r#type) / SECONDS_PER_MINUTE;
        let Some(notice) = JobNotice::make(
            &command.r#type,
            &command.state,
            &command.machine,
            command.workload_id.as_deref(),
            minutes,
        ) else {
            return Ok(());
        };
        self.database.execute(
            "INSERT OR IGNORE INTO notifications (user, kind, title, detail, command_id, machine_id, workload_id, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            &[
                SqlValue::text(&command.actor),
                SqlValue::Text(notice.kind),
                SqlValue::Text(notice.title),
                SqlValue::Text(notice.detail),
                SqlValue::text(&command.id),
                SqlValue::text(&command.machine),
                SqlValue::opt_text(command.workload_id.as_deref()),
                SqlValue::Int(now),
            ],
        )?;
        Ok(())
    }

    /// Returns a page of notifications newest-first, isolated to `user`.
    pub fn page(
        &self,
        user: &str,
        page: i64,
        page_size: i64,
        unread_only: bool,
    ) -> Result<NotificationPage, DatabaseError> {
        let size = page_size.clamp(1, Self::MAX_PAGE_SIZE);
        let offset = (page.max(1) - 1) * size;
        let unread_count = self.unread_count(user)?;
        let rows = if unread_only {
            self.unread_rows(user, size, offset)?
        } else {
            self.all_rows(user, size, offset)?
        };
        let total = if unread_only {
            unread_count
        } else {
            self.count_all(user)?
        };
        Ok(NotificationPage {
            rows,
            total,
            unread_count,
        })
    }

    /// Counts unread notifications for `user`.
    pub fn unread_count(&self, user: &str) -> Result<i64, DatabaseError> {
        let rows = self.database.query(
            "SELECT COUNT(*) AS n FROM notifications WHERE user = ? AND read_at IS NULL",
            &[SqlValue::text(user)],
        )?;
        Ok(rows.first().map(|r| r.int("n")).unwrap_or(0))
    }

    /// Marks up to [`Self::MAX_IDS_PER_MARK`] notification IDs read for `user` inside a transaction.
    pub fn mark_read(&self, user: &str, ids: &[i64], now: i64) -> Result<usize, DatabaseError> {
        self.database.transaction(|conn| {
            let mut changed = 0usize;
            for id in ids.iter().take(Self::MAX_IDS_PER_MARK) {
                changed += conn.execute(
                    "UPDATE notifications SET read_at = ? WHERE id = ? AND user = ? AND read_at IS NULL",
                    rusqlite::params![now, id, user],
                )?;
            }
            Ok(changed)
        })
    }

    /// Marks every unread notification of `user` read.
    pub fn mark_all_read(&self, user: &str, now: i64) -> Result<usize, DatabaseError> {
        self.database.execute(
            "UPDATE notifications SET read_at = ? WHERE user = ? AND read_at IS NULL",
            &[SqlValue::Int(now), SqlValue::text(user)],
        )
    }

    /// Deletes notifications older than `RETENTION_DAYS` (`30` days before `now`).
    pub fn prune(&self, now: i64) -> Result<usize, DatabaseError> {
        let cutoff = now - Self::RETENTION_DAYS * SECONDS_PER_DAY;
        self.database.execute(
            "DELETE FROM notifications WHERE created_at < ?",
            &[SqlValue::Int(cutoff)],
        )
    }

    fn count_all(&self, user: &str) -> Result<i64, DatabaseError> {
        let rows = self.database.query(
            "SELECT COUNT(*) AS n FROM notifications WHERE user = ?",
            &[SqlValue::text(user)],
        )?;
        Ok(rows.first().map(|r| r.int("n")).unwrap_or(0))
    }

    fn all_rows(
        &self,
        user: &str,
        size: i64,
        offset: i64,
    ) -> Result<Vec<NotificationRow>, DatabaseError> {
        let rows = self.database.query(
            "SELECT id, kind, title, detail, command_id, machine_id, workload_id, created_at, read_at \
             FROM notifications WHERE user = ? ORDER BY created_at DESC, id DESC LIMIT ? OFFSET ?",
            &[SqlValue::text(user), SqlValue::Int(size), SqlValue::Int(offset)],
        )?;
        Ok(rows.iter().map(notification_from_row).collect())
    }

    fn unread_rows(
        &self,
        user: &str,
        size: i64,
        offset: i64,
    ) -> Result<Vec<NotificationRow>, DatabaseError> {
        let rows = self.database.query(
            "SELECT id, kind, title, detail, command_id, machine_id, workload_id, created_at, read_at \
             FROM notifications WHERE user = ? AND read_at IS NULL ORDER BY created_at DESC, id DESC LIMIT ? OFFSET ?",
            &[SqlValue::text(user), SqlValue::Int(size), SqlValue::Int(offset)],
        )?;
        Ok(rows.iter().map(notification_from_row).collect())
    }
}

fn notification_from_row(row: &Row) -> NotificationRow {
    NotificationRow {
        id: row.int("id"),
        kind: row.string_owned("kind"),
        title: row.string_owned("title"),
        detail: row.string_owned("detail"),
        command_id: row.string_owned("command_id"),
        machine: row.string_owned("machine_id"),
        workload_id: row.optional_string("workload_id"),
        created_at: iso_utc(row.int("created_at")),
        read_at: row.optional_int("read_at").map(iso_utc),
    }
}
