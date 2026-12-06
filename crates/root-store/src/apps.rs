//! Per-VM app installation intent and state (`Apps/AppStateStore.swift` + `AppFinish.swift`).

use crate::db::{Database, DatabaseError, Row, SqlValue};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// App setup phase stored in `workload_app_state.state` (`AppPhase` in `AppRecord.swift`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppPhase {
    None,
    Installing,
    Ready,
    Failed,
}

impl AppPhase {
    pub fn from_raw(raw: &str) -> Self {
        match raw {
            "installing" => Self::Installing,
            "ready" => Self::Ready,
            "failed" => Self::Failed,
            _ => Self::None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Installing => "installing",
            Self::Ready => "ready",
            Self::Failed => "failed",
        }
    }
}

/// Stored app state for one VM (`AppRecord` in `RootCore/Apps/AppRecord.swift`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppRecord {
    pub app: String,
    pub phase: AppPhase,
    pub message: Option<String>,
    pub version: Option<String>,
    pub installer_sha256: Option<String>,
    pub log_tail: Vec<String>,
    pub started_at: Option<i64>,
    pub updated_at: i64,
}

impl AppRecord {
    pub const INSTALLING_TIMEOUT_SECONDS: i64 = 30 * 60;
    pub const RETRY_WAIT_SECONDS: i64 = 60;
    pub const INTERRUPTED_MESSAGE: &'static str =
        "Setting up the app did not finish. The parent may have restarted. Try again.";
    pub const UNCLEAR_FAILURE_MESSAGE: &'static str = "Setting up the app failed. Try again.";
    pub const OLD_HELPER_FAILURE: &'static str =
        "This machine's helper is too old for apps. Press Update helper in its Environment tab.";

    /// Evaluates the record at `now`: an `Installing` phase older than 30 minutes reads as `Failed`.
    pub fn at_time(&self, now: i64) -> Self {
        if self.phase != AppPhase::Installing {
            return self.clone();
        }
        let Some(started_at) = self.started_at else {
            return self.clone();
        };
        if now - started_at < Self::INSTALLING_TIMEOUT_SECONDS {
            return self.clone();
        }
        Self {
            app: self.app.clone(),
            phase: AppPhase::Failed,
            message: Some(Self::INTERRUPTED_MESSAGE.to_owned()),
            version: self.version.clone(),
            installer_sha256: self.installer_sha256.clone(),
            log_tail: self.log_tail.clone(),
            started_at: Some(started_at),
            updated_at: started_at + Self::INSTALLING_TIMEOUT_SECONDS,
        }
    }

    /// Returns `true` when the heartbeat loop may start installing the app at `now`.
    pub fn may_start_from_heartbeat(&self, now: i64) -> bool {
        let current = self.at_time(now);
        match current.phase {
            AppPhase::None => true,
            AppPhase::Installing | AppPhase::Ready => false,
            AppPhase::Failed => now - current.updated_at >= Self::RETRY_WAIT_SECONDS,
        }
    }
}

/// Reduced helper reply to an app install call (`AppInstallOutcome` in `RootCore/Apps/AppInstallOutcome.swift`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppInstallOutcome {
    Installed {
        version: Option<String>,
        installer_sha256: Option<String>,
        changed: bool,
    },
    Failed {
        message: String,
        log_tail: Vec<String>,
    },
    HelperTooOld,
    NotDone,
}

/// Store-level terminal or retryable outcome of an app install (`AppFinish` in `Apps/AppFinish.swift`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppFinish {
    Ready {
        version: Option<String>,
        installer_sha256: Option<String>,
    },
    Failed {
        message: String,
        log_tail: Vec<String>,
    },
    Waiting,
}

impl From<AppInstallOutcome> for AppFinish {
    fn from(outcome: AppInstallOutcome) -> Self {
        match outcome {
            AppInstallOutcome::Installed {
                version,
                installer_sha256,
                ..
            } => Self::Ready {
                version,
                installer_sha256,
            },
            AppInstallOutcome::Failed { message, log_tail } => Self::Failed { message, log_tail },
            AppInstallOutcome::HelperTooOld => Self::Failed {
                message: AppRecord::OLD_HELPER_FAILURE.to_owned(),
                log_tail: Vec::new(),
            },
            AppInstallOutcome::NotDone => Self::Waiting,
        }
    }
}

impl AppFinish {
    /// Audit result string (`"ready"` or `"failed"`), or `None` for `Waiting`.
    pub fn audit_result(&self) -> Option<&'static str> {
        match self {
            Self::Ready { .. } => Some(AppPhase::Ready.as_str()),
            Self::Failed { .. } => Some(AppPhase::Failed.as_str()),
            Self::Waiting => None,
        }
    }

    /// Installer SHA-256 recorded on a `Ready` outcome, if reported.
    pub fn installer_sha256(&self) -> Option<&str> {
        let Self::Ready {
            installer_sha256, ..
        } = self
        else {
            return None;
        };
        installer_sha256.as_deref()
    }
}

/// Per-VM app installation state store (`workload_app_state` table).
#[derive(Debug, Clone)]
pub struct AppStateStore {
    database: Database,
}

impl AppStateStore {
    /// Creates an `AppStateStore` backed by `database`.
    pub fn new(database: impl Into<Database>) -> Self {
        Self {
            database: database.into(),
        }
    }

    /// Records that `app` is wanted in `(machine, workload)` with `state = 'none'`, replacing any prior row.
    pub fn record_intent(
        &self,
        app: &str,
        workload: &str,
        machine: &str,
        now: i64,
    ) -> Result<(), DatabaseError> {
        self.database.execute(
            "INSERT INTO workload_app_state (machine_id, workload_id, app, state, message, version, installer_sha256, log_tail_json, started_at, updated_at) \
             VALUES (?, ?, ?, 'none', NULL, NULL, NULL, '[]', NULL, ?) \
             ON CONFLICT (machine_id, workload_id) DO UPDATE SET \
               app = excluded.app, state = 'none', message = NULL, version = NULL, installer_sha256 = NULL, \
               log_tail_json = '[]', started_at = NULL, updated_at = excluded.updated_at",
            &[
                SqlValue::text(machine),
                SqlValue::text(workload),
                SqlValue::text(app),
                SqlValue::Int(now),
            ],
        )?;
        Ok(())
    }

    /// Reads the stored [`AppRecord`] for `(machine, workload)`, if any.
    pub fn record(&self, workload: &str, machine: &str) -> Result<Option<AppRecord>, DatabaseError> {
        let rows = self.database.query(
            "SELECT * FROM workload_app_state WHERE machine_id = ? AND workload_id = ?",
            &[SqlValue::text(machine), SqlValue::text(workload)],
        )?;
        Ok(rows.first().map(record_from_row))
    }

    /// Reads all [`AppRecord`] entries on `machine` keyed by `workload_id`.
    pub fn records(&self, machine: &str) -> Result<HashMap<String, AppRecord>, DatabaseError> {
        let rows = self.database.query(
            "SELECT * FROM workload_app_state WHERE machine_id = ?",
            &[SqlValue::text(machine)],
        )?;
        let mut map = HashMap::with_capacity(rows.len());
        for row in &rows {
            map.entry(row.string_owned("workload_id"))
                .or_insert_with(|| record_from_row(row));
        }
        Ok(map)
    }

    /// Marks an existing wish for `(machine, workload)` as `installing` at `now` (no-op if no wish exists).
    pub fn begin(&self, workload: &str, machine: &str, now: i64) -> Result<(), DatabaseError> {
        self.database.execute(
            "UPDATE workload_app_state SET state = 'installing', message = NULL, log_tail_json = '[]', \
             started_at = ?, updated_at = ? WHERE machine_id = ? AND workload_id = ?",
            &[
                SqlValue::Int(now),
                SqlValue::Int(now),
                SqlValue::text(machine),
                SqlValue::text(workload),
            ],
        )?;
        Ok(())
    }

    /// Records the finish outcome (`Ready`, `Failed`, or `Waiting`) at `now`.
    pub fn finish(
        &self,
        workload: &str,
        machine: &str,
        outcome: &AppFinish,
        now: i64,
    ) -> Result<(), DatabaseError> {
        let (state, message, version, sha, log) = finish_columns(outcome);
        let log_json = serde_json::to_string(log)?;
        self.database.execute(
            "UPDATE workload_app_state SET state = ?, message = ?, version = ?, installer_sha256 = ?, \
             log_tail_json = ?, updated_at = ? WHERE machine_id = ? AND workload_id = ?",
            &[
                SqlValue::text(state),
                SqlValue::opt_text(message),
                SqlValue::opt_text(version),
                SqlValue::opt_text(sha),
                SqlValue::Text(log_json),
                SqlValue::Int(now),
                SqlValue::text(machine),
                SqlValue::text(workload),
            ],
        )?;
        Ok(())
    }

    /// Sorted list of workload IDs on `machine` whose app install may start from a heartbeat at `now`.
    pub fn pending_workloads(&self, machine: &str, now: i64) -> Result<Vec<String>, DatabaseError> {
        let mut ids: Vec<String> = self
            .records(machine)?
            .into_iter()
            .filter(|(_, rec)| rec.may_start_from_heartbeat(now))
            .map(|(wl, _)| wl)
            .collect();
        ids.sort();
        Ok(ids)
    }

    /// Deletes stored app state for one VM.
    pub fn forget(&self, workload: &str, machine: &str) -> Result<(), DatabaseError> {
        self.database.execute(
            "DELETE FROM workload_app_state WHERE machine_id = ? AND workload_id = ?",
            &[SqlValue::text(machine), SqlValue::text(workload)],
        )?;
        Ok(())
    }

    /// Deletes stored app state for every VM on `machine`.
    pub fn forget_machine(&self, machine: &str) -> Result<(), DatabaseError> {
        self.database.execute(
            "DELETE FROM workload_app_state WHERE machine_id = ?",
            &[SqlValue::text(machine)],
        )?;
        Ok(())
    }
}

const EMPTY_LOG: &[String] = &[];

fn finish_columns(
    outcome: &AppFinish,
) -> (
    &'static str,
    Option<&str>,
    Option<&str>,
    Option<&str>,
    &[String],
) {
    match outcome {
        AppFinish::Ready {
            version,
            installer_sha256,
        } => (
            AppPhase::Ready.as_str(),
            None,
            version.as_deref(),
            installer_sha256.as_deref(),
            EMPTY_LOG,
        ),
        AppFinish::Failed { message, log_tail } => (
            AppPhase::Failed.as_str(),
            Some(message.as_str()),
            None,
            None,
            log_tail.as_slice(),
        ),
        AppFinish::Waiting => (AppPhase::None.as_str(), None, None, None, EMPTY_LOG),
    }
}

fn record_from_row(row: &Row) -> AppRecord {
    let log_tail = serde_json::from_str::<Vec<String>>(row.string("log_tail_json"))
        .unwrap_or_default();
    AppRecord {
        app: row.string_owned("app"),
        phase: AppPhase::from_raw(row.string("state")),
        message: row.optional_string("message"),
        version: row.optional_string("version"),
        installer_sha256: row.optional_string("installer_sha256"),
        log_tail,
        started_at: row.optional_int("started_at"),
        updated_at: row.int("updated_at"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Migrations;

    const NOW: i64 = 1_800_000_000;

    fn setup() -> AppStateStore {
        let db = Database::open_in_memory().expect("open db");
        Migrations::migrate(&db).expect("migrate");
        AppStateStore::new(db)
    }

    #[test]
    fn app_wish_lifecycle_retry_wait_timeout_and_forget() {
        let store = setup();
        assert_eq!(store.record("vm1", "mini").expect("none"), None);
        assert_eq!(
            store.pending_workloads("mini", NOW).expect("empty"),
            Vec::<String>::new()
        );

        // Beginning without a wish creates nothing.
        store.begin("vm1", "mini", NOW).expect("begin no-op");
        assert_eq!(store.record("vm1", "mini").expect("still none"), None);

        store
            .record_intent("openclaw", "vm1", "mini", NOW)
            .expect("intent");
        let wished = store.record("vm1", "mini").expect("get").expect("some");
        assert_eq!(wished.phase, AppPhase::None);
        assert_eq!(
            store.pending_workloads("mini", NOW).expect("pending"),
            vec!["vm1"]
        );

        store.begin("vm1", "mini", NOW).expect("begin");
        let installing = store.record("vm1", "mini").expect("get").expect("some");
        assert_eq!(installing.phase, AppPhase::Installing);
        assert_eq!(installing.started_at, Some(NOW));
        assert!(store
            .pending_workloads("mini", NOW + 5)
            .expect("not pending while running")
            .is_empty());
        assert_eq!(
            installing
                .at_time(NOW + AppRecord::INSTALLING_TIMEOUT_SECONDS)
                .phase,
            AppPhase::Failed
        );

        store
            .finish(
                "vm1",
                "mini",
                &AppFinish::Failed {
                    message: "No network".to_owned(),
                    log_tail: vec!["a".to_owned(), "b".to_owned()],
                },
                NOW,
            )
            .expect("fail");
        assert!(store
            .pending_workloads("mini", NOW + 59)
            .expect("wait 60s")
            .is_empty());
        assert_eq!(
            store.pending_workloads("mini", NOW + 60).expect("after 60s"),
            vec!["vm1"]
        );

        store
            .finish("vm1", "mini", &AppFinish::Waiting, NOW)
            .expect("waiting");
        assert_eq!(
            store.record("vm1", "mini").expect("get").map(|r| r.phase),
            Some(AppPhase::None)
        );

        store
            .finish(
                "vm1",
                "mini",
                &AppFinish::Ready {
                    version: Some("1.0".to_owned()),
                    installer_sha256: Some("ab".to_owned()),
                },
                NOW + 60,
            )
            .expect("ready");
        let ready = store.record("vm1", "mini").expect("get").expect("some");
        assert_eq!(ready.phase, AppPhase::Ready);
        assert_eq!(ready.version.as_deref(), Some("1.0"));
        assert_eq!(ready.installer_sha256.as_deref(), Some("ab"));
        assert!(store
            .pending_workloads("mini", NOW + 9_999)
            .expect("ready stays done")
            .is_empty());

        store
            .record_intent("hermes", "vm2", "mini", NOW)
            .expect("vm2");
        store
            .record_intent("openclaw", "vm1", "dgx", NOW)
            .expect("dgx");
        store.forget("vm1", "mini").expect("forget vm1");
        assert_eq!(store.records("mini").expect("mini").len(), 1);
        store.forget_machine("mini").expect("forget mini");
        assert!(store.records("mini").expect("empty").is_empty());
        assert_eq!(store.records("dgx").expect("dgx untouched").len(), 1);
    }

    #[test]
    fn finish_from_outcome_maps_every_helper_answer() {
        assert_eq!(
            AppFinish::from(AppInstallOutcome::Installed {
                version: Some("1".to_owned()),
                installer_sha256: Some("ab".to_owned()),
                changed: false,
            }),
            AppFinish::Ready {
                version: Some("1".to_owned()),
                installer_sha256: Some("ab".to_owned()),
            }
        );
        assert_eq!(
            AppFinish::from(AppInstallOutcome::HelperTooOld),
            AppFinish::Failed {
                message: AppRecord::OLD_HELPER_FAILURE.to_owned(),
                log_tail: Vec::new(),
            }
        );
        assert_eq!(
            AppFinish::from(AppInstallOutcome::NotDone),
            AppFinish::Waiting
        );
        assert_eq!(AppFinish::Waiting.audit_result(), None);
        assert_eq!(
            AppFinish::Ready {
                version: None,
                installer_sha256: Some("ab".to_owned()),
            }
            .installer_sha256(),
            Some("ab")
        );
    }
}
