//! Per-VM SSH public keys, revision tracking, and sshd setup progress (`SshKeys/SshKeyStore.swift`).

use crate::db::{Database, DatabaseError, Row, SqlValue};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Maximum SSH public keys permitted per VM (`SshKeyRules.maxKeysPerVM = 20`).
pub const MAX_KEYS_PER_VM: i64 = 20;

/// Validated OpenSSH public key (`ParsedSshKey` in `RootCore/SshKeys/SshKeyRules.swift`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSshKey {
    pub key_type: String,
    pub blob: String,
    pub comment: String,
    pub fingerprint: String,
}

impl ParsedSshKey {
    /// Normalized `authorized_keys` line (`"<type> <blob>"` when `comment` is empty, otherwise `"<type> <blob> <comment>"`).
    pub fn line(&self) -> String {
        if self.comment.is_empty() {
            return format!("{} {}", self.key_type, self.blob);
        }
        format!("{} {} {}", self.key_type, self.blob, self.comment)
    }
}

/// Public metadata of one stored SSH key (never includes `blob`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshKeyRecord {
    pub id: String,
    #[serde(rename = "type")]
    pub key_type: String,
    pub fingerprint: String,
    pub comment: String,
    #[serde(alias = "addedAt")]
    pub added_at: i64,
}

/// Normalized lines and revision read atomically for applying keys to a VM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshKeySnapshot {
    pub lines: Vec<String>,
    pub revision: i64,
}

/// Applied flag and helper-reported sshd status for one VM.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshKeyState {
    pub applied: bool,
    pub sshd: Option<String>,
}

/// Phase of setting up `sshd` inside a VM (`SshdPhase` in `SshdProgress.swift`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SshdPhase {
    Idle,
    Installing,
    Failed,
}

impl SshdPhase {
    pub fn from_raw(raw: &str) -> Self {
        match raw {
            "installing" => Self::Installing,
            "failed" => Self::Failed,
            _ => Self::Idle,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Installing => "installing",
            Self::Failed => "failed",
        }
    }
}

/// Progress of setting up `sshd` inside a VM (`SshdProgress` in `RootCore/SshKeys/SshdProgress.swift`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshdProgress {
    pub phase: SshdPhase,
    pub message: Option<String>,
    pub since: Option<i64>,
}

impl SshdProgress {
    pub const INSTALLING_TIMEOUT_SECONDS: i64 = 6 * 60;
    pub const RETRY_WAIT_SECONDS: i64 = 60;
    pub const INTERRUPTED_MESSAGE: &'static str =
        "Setting up SSH did not finish. The parent may have restarted. Try again.";

    /// Idle progress sentinel.
    pub fn idle() -> Self {
        Self {
            phase: SshdPhase::Idle,
            message: None,
            since: None,
        }
    }

    /// Evaluates progress at `now`: an `Installing` phase older than 6 minutes becomes `Failed`.
    pub fn at_time(&self, now: i64) -> Self {
        if self.phase != SshdPhase::Installing {
            return self.clone();
        }
        let Some(since) = self.since else {
            return self.clone();
        };
        if now - since < Self::INSTALLING_TIMEOUT_SECONDS {
            return self.clone();
        }
        Self {
            phase: SshdPhase::Failed,
            message: Some(Self::INTERRUPTED_MESSAGE.to_owned()),
            since: Some(since + Self::INSTALLING_TIMEOUT_SECONDS),
        }
    }

    /// Returns `true` when the heartbeat loop may trigger an apply at `now`.
    pub fn may_start_from_heartbeat(&self, now: i64) -> bool {
        let current = self.at_time(now);
        match current.phase {
            SshdPhase::Idle => true,
            SshdPhase::Installing => false,
            SshdPhase::Failed => now - current.since.unwrap_or(0) >= Self::RETRY_WAIT_SECONDS,
        }
    }
}

/// Errors returned by [`SshKeyStore::add`] and [`SshKeyStore::remove`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SshKeyError {
    #[error("this SSH key is already added to the VM")]
    Duplicate,
    #[error("a VM may have at most 20 SSH keys")]
    TooMany,
    #[error("SSH key not found")]
    NotFound,
    #[error(transparent)]
    Database(#[from] DatabaseError),
}

/// Per-VM SSH key and state store (`workload_ssh_keys` + `workload_ssh_state`).
#[derive(Debug, Clone)]
pub struct SshKeyStore {
    database: Database,
}

impl SshKeyStore {
    /// Creates an `SshKeyStore` backed by `database`.
    pub fn new(database: impl Into<Database>) -> Self {
        Self {
            database: database.into(),
        }
    }

    /// Adds a key to `(machine, workload)`, enforcing uniqueness of `blob` and the 20-key cap,
    /// and bumps `revision` while resetting `applied = 0`.
    pub fn add(
        &self,
        key: &ParsedSshKey,
        id: &str,
        workload: &str,
        machine: &str,
        now: i64,
    ) -> Result<(), SshKeyError> {
        self.database.try_transaction(|_conn| {
            let existing = self.database.query(
                "SELECT 1 AS found FROM workload_ssh_keys WHERE machine_id = ? AND workload_id = ? AND blob = ?",
                &[
                    SqlValue::text(machine),
                    SqlValue::text(workload),
                    SqlValue::text(&key.blob),
                ],
            )?;
            if !existing.is_empty() {
                return Err(SshKeyError::Duplicate);
            }
            let count = self
                .database
                .query(
                    "SELECT COUNT(*) AS total FROM workload_ssh_keys WHERE machine_id = ? AND workload_id = ?",
                    &[SqlValue::text(machine), SqlValue::text(workload)],
                )?
                .first()
                .map(|r| r.int("total"))
                .unwrap_or(0);
            if count >= MAX_KEYS_PER_VM {
                return Err(SshKeyError::TooMany);
            }
            self.database.execute(
                "INSERT INTO workload_ssh_keys (id, workload_id, machine_id, key_type, blob, comment, fingerprint, added_at) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                &[
                    SqlValue::text(id),
                    SqlValue::text(workload),
                    SqlValue::text(machine),
                    SqlValue::text(&key.key_type),
                    SqlValue::text(&key.blob),
                    SqlValue::text(&key.comment),
                    SqlValue::text(&key.fingerprint),
                    SqlValue::Int(now),
                ],
            )?;
            self.mark_changed(workload, machine)?;
            Ok(())
        })
    }

    /// Removes one key from `(machine, workload)`, marks the VM unapplied, and returns the key's fingerprint.
    pub fn remove(&self, id: &str, workload: &str, machine: &str) -> Result<String, SshKeyError> {
        self.database.try_transaction(|_conn| {
            let rows = self.database.query(
                "SELECT fingerprint FROM workload_ssh_keys WHERE id = ? AND machine_id = ? AND workload_id = ?",
                &[
                    SqlValue::text(id),
                    SqlValue::text(machine),
                    SqlValue::text(workload),
                ],
            )?;
            let Some(found) = rows.first() else {
                return Err(SshKeyError::NotFound);
            };
            let fingerprint = found.string_owned("fingerprint");
            self.database.execute(
                "DELETE FROM workload_ssh_keys WHERE id = ?",
                &[SqlValue::text(id)],
            )?;
            self.mark_changed(workload, machine)?;
            Ok(fingerprint)
        })
    }

    /// Lists stored keys for `(machine, workload)` ordered by `added_at, rowid`.
    pub fn list(&self, workload: &str, machine: &str) -> Result<Vec<SshKeyRecord>, DatabaseError> {
        let rows = self.database.query(
            "SELECT id, key_type, fingerprint, comment, added_at FROM workload_ssh_keys \
             WHERE machine_id = ? AND workload_id = ? ORDER BY added_at, rowid",
            &[SqlValue::text(machine), SqlValue::text(workload)],
        )?;
        Ok(rows
            .iter()
            .map(|r| SshKeyRecord {
                id: r.string_owned("id"),
                key_type: r.string_owned("key_type"),
                fingerprint: r.string_owned("fingerprint"),
                comment: r.string_owned("comment"),
                added_at: r.int("added_at"),
            })
            .collect())
    }

    /// Returns applied status and helper-reported sshd state (`applied = true` when never touched).
    pub fn state(&self, workload: &str, machine: &str) -> Result<SshKeyState, DatabaseError> {
        let rows = self.database.query(
            "SELECT applied, sshd FROM workload_ssh_state WHERE machine_id = ? AND workload_id = ?",
            &[SqlValue::text(machine), SqlValue::text(workload)],
        )?;
        let Some(row) = rows.first() else {
            return Ok(SshKeyState {
                applied: true,
                sshd: None,
            });
        };
        Ok(SshKeyState {
            applied: row.int("applied") == 1,
            sshd: row.optional_string("sshd"),
        })
    }

    /// Reads the normalized `authorized_keys` lines and current `revision` atomically.
    pub fn snapshot(
        &self,
        workload: &str,
        machine: &str,
    ) -> Result<SshKeySnapshot, DatabaseError> {
        self.database.transaction(|_conn| {
            let key_rows = self.database.query(
                "SELECT key_type, blob, comment FROM workload_ssh_keys \
                 WHERE machine_id = ? AND workload_id = ? ORDER BY added_at, rowid",
                &[SqlValue::text(machine), SqlValue::text(workload)],
            )?;
            let lines = key_rows
                .iter()
                .map(|r| {
                    ParsedSshKey {
                        key_type: r.string_owned("key_type"),
                        blob: r.string_owned("blob"),
                        comment: r.string_owned("comment"),
                        fingerprint: String::new(),
                    }
                    .line()
                })
                .collect();
            let revision = self
                .database
                .query(
                    "SELECT revision FROM workload_ssh_state WHERE machine_id = ? AND workload_id = ?",
                    &[SqlValue::text(machine), SqlValue::text(workload)],
                )?
                .first()
                .map(|r| r.int("revision"))
                .unwrap_or(0);
            Ok(SshKeySnapshot { lines, revision })
        })
    }

    /// Records the helper's apply outcome only if `revision` still matches `workload_ssh_state.revision`.
    pub fn record_apply(
        &self,
        workload: &str,
        machine: &str,
        revision: i64,
        applied: bool,
        sshd: Option<&str>,
    ) -> Result<(), DatabaseError> {
        self.database.execute(
            "UPDATE workload_ssh_state SET applied = ?, sshd = COALESCE(?, sshd) \
             WHERE machine_id = ? AND workload_id = ? AND revision = ?",
            &[
                SqlValue::Int(i64::from(applied)),
                SqlValue::opt_text(sshd),
                SqlValue::text(machine),
                SqlValue::text(workload),
                SqlValue::Int(revision),
            ],
        )?;
        Ok(())
    }

    /// Lists workload IDs on `machine` with `applied = 0` that are eligible for a heartbeat apply at `now`.
    pub fn pending_workloads(&self, machine: &str, now: i64) -> Result<Vec<String>, DatabaseError> {
        let rows = self.database.query(
            "SELECT * FROM workload_ssh_state WHERE machine_id = ? AND applied = 0",
            &[SqlValue::text(machine)],
        )?;
        Ok(rows
            .iter()
            .filter(|r| progress_from_row(r).may_start_from_heartbeat(now))
            .map(|r| r.string_owned("workload_id"))
            .collect())
    }

    /// Reads the raw stored `SshdProgress` for `(machine, workload)`.
    pub fn progress(&self, workload: &str, machine: &str) -> Result<SshdProgress, DatabaseError> {
        let rows = self.database.query(
            "SELECT * FROM workload_ssh_state WHERE machine_id = ? AND workload_id = ?",
            &[SqlValue::text(machine), SqlValue::text(workload)],
        )?;
        Ok(rows
            .first()
            .map(progress_from_row)
            .unwrap_or_else(SshdProgress::idle))
    }

    /// Marks `(machine, workload)` as `installing` starting at `now`.
    pub fn begin_apply(
        &self,
        workload: &str,
        machine: &str,
        now: i64,
    ) -> Result<(), DatabaseError> {
        self.set_progress(
            &SshdProgress {
                phase: SshdPhase::Installing,
                message: None,
                since: Some(now),
            },
            workload,
            machine,
        )
    }

    /// Completes an apply: `failure = None` resets to `idle`; `Some(msg)` records `failed` at `now`.
    pub fn finish_apply(
        &self,
        workload: &str,
        machine: &str,
        failure: Option<&str>,
        now: i64,
    ) -> Result<(), DatabaseError> {
        let progress = match failure {
            Some(msg) => SshdProgress {
                phase: SshdPhase::Failed,
                message: Some(msg.to_owned()),
                since: Some(now),
            },
            None => SshdProgress::idle(),
        };
        self.set_progress(&progress, workload, machine)
    }

    /// Deletes all keys and state for one VM.
    pub fn forget(&self, workload: &str, machine: &str) -> Result<(), DatabaseError> {
        self.database.transaction(|_conn| {
            self.database.execute(
                "DELETE FROM workload_ssh_keys WHERE machine_id = ? AND workload_id = ?",
                &[SqlValue::text(machine), SqlValue::text(workload)],
            )?;
            self.database.execute(
                "DELETE FROM workload_ssh_state WHERE machine_id = ? AND workload_id = ?",
                &[SqlValue::text(machine), SqlValue::text(workload)],
            )?;
            Ok(())
        })
    }

    /// Deletes all keys and state for every VM on `machine`.
    pub fn forget_machine(&self, machine: &str) -> Result<(), DatabaseError> {
        self.database.execute(
            "DELETE FROM workload_ssh_keys WHERE machine_id = ?",
            &[SqlValue::text(machine)],
        )?;
        self.database.execute(
            "DELETE FROM workload_ssh_state WHERE machine_id = ?",
            &[SqlValue::text(machine)],
        )?;
        Ok(())
    }

    fn set_progress(
        &self,
        progress: &SshdProgress,
        workload: &str,
        machine: &str,
    ) -> Result<(), DatabaseError> {
        self.database.execute(
            "INSERT INTO workload_ssh_state (workload_id, machine_id, revision, applied, sshd_state, sshd_message, sshd_since) \
             VALUES (?, ?, 0, 0, ?, ?, ?) \
             ON CONFLICT (machine_id, workload_id) DO UPDATE SET \
               sshd_state = excluded.sshd_state, sshd_message = excluded.sshd_message, sshd_since = excluded.sshd_since",
            &[
                SqlValue::text(workload),
                SqlValue::text(machine),
                SqlValue::text(progress.phase.as_str()),
                SqlValue::opt_text(progress.message.as_deref()),
                SqlValue::opt_int(progress.since),
            ],
        )?;
        Ok(())
    }

    fn mark_changed(&self, workload: &str, machine: &str) -> Result<(), DatabaseError> {
        self.database.execute(
            "INSERT INTO workload_ssh_state (workload_id, machine_id, revision, applied) VALUES (?, ?, 1, 0) \
             ON CONFLICT (machine_id, workload_id) DO UPDATE SET revision = revision + 1, applied = 0",
            &[SqlValue::text(workload), SqlValue::text(machine)],
        )?;
        Ok(())
    }
}

fn progress_from_row(row: &Row) -> SshdProgress {
    SshdProgress {
        phase: SshdPhase::from_raw(row.string("sshd_state")),
        message: row.optional_string("sshd_message"),
        since: row.optional_int("sshd_since"),
    }
}
