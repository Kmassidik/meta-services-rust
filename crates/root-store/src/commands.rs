//! Operator and MCP machine commands (`Machines/CommandStore.swift`).

use crate::audit::{iso_utc, parse_iso_utc};
use crate::db::{Database, DatabaseError, Row, SqlValue};
use crate::jobs::{JobState, JobSteps, NotificationStore};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Active chat bundle command kind (`BundleCommandKind` in `RuvioStatus.swift`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BundleCommandKind {
    #[serde(rename = "bundle_install")]
    Install,
    #[serde(rename = "bundle_uninstall")]
    Uninstall,
}

impl BundleCommandKind {
    /// Parses `"bundle_install"` or `"bundle_uninstall"` into [`BundleCommandKind`].
    pub fn from_type(command_type: &str) -> Option<Self> {
        match command_type {
            "bundle_install" => Some(Self::Install),
            "bundle_uninstall" => Some(Self::Uninstall),
            _ => None,
        }
    }

    /// Returns the wire/database command `type` string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Install => "bundle_install",
            Self::Uninstall => "bundle_uninstall",
        }
    }
}

/// Sum of RAM and disk promised to unfinished (`queued` / `running`) `create` commands on one machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PromisedResources {
    pub ram_mb: i64,
    pub disk_gb: i64,
}

/// Stored row from `commands` (`CommandRow` in `CommandStore.swift`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandRow {
    pub id: String,
    pub machine: String,
    #[serde(alias = "workloadId")]
    pub workload_id: Option<String>,
    #[serde(rename = "type")]
    pub r#type: String,
    pub state: String,
    pub params: HashMap<String, String>,
    pub result: Option<HashMap<String, String>>,
    pub actor: String,
    #[serde(alias = "createdAt")]
    pub created_at: String,
    #[serde(alias = "finishedAt")]
    pub finished_at: Option<String>,
    pub step: Option<String>,
    #[serde(alias = "stepAt")]
    pub step_at: Option<String>,
}

impl CommandRow {
    /// Parses `created_at` back into Unix epoch seconds.
    pub fn created_epoch(&self) -> Option<i64> {
        parse_iso_utc(&self.created_at)
    }
}

const SELECT_COLUMNS: &str =
    "SELECT id, machine_id, workload_id, type, params_json, state, result_json, actor, created_at, finished_at, step, step_at FROM commands";

/// Machine command queue and lifecycle store (`Machines/CommandStore.swift`).
#[derive(Debug, Clone)]
pub struct CommandStore {
    database: Database,
}

impl CommandStore {
    /// Maximum rows returned by [`CommandStore::recent`] (`200`).
    pub const MAX_PAGE: i64 = 200;

    /// Creates a `CommandStore` backed by `database`.
    pub fn new(database: impl Into<Database>) -> Self {
        Self {
            database: database.into(),
        }
    }

    /// Inserts a new command in `'queued'` state.
    #[allow(clippy::too_many_arguments)]
    pub fn create(
        &self,
        id: &str,
        machine: &str,
        workload_id: Option<&str>,
        command_type: &str,
        params: &HashMap<String, String>,
        actor: &str,
        now: i64,
    ) -> Result<(), DatabaseError> {
        let params_json = serde_json::to_string(params)?;
        self.database.execute(
            "INSERT INTO commands (id, machine_id, workload_id, type, params_json, state, actor, created_at) \
             VALUES (?, ?, ?, ?, ?, 'queued', ?, ?)",
            &[
                SqlValue::text(id),
                SqlValue::text(machine),
                SqlValue::opt_text(workload_id),
                SqlValue::text(command_type),
                SqlValue::Text(params_json),
                SqlValue::text(actor),
                SqlValue::Int(now),
            ],
        )?;
        Ok(())
    }

    /// Advances a job's state. Once a job is in a final state it can never be reopened or overwritten,
    /// and the first transition into a final state atomically records a user notification.
    pub fn update(
        &self,
        id: &str,
        state: &str,
        result: Option<&HashMap<String, String>>,
        now: i64,
    ) -> Result<bool, DatabaseError> {
        self.database.transaction(|_conn| {
            let Some(before) = self.get(id)? else {
                return Ok(false);
            };
            if JobState::is_final(&before.state) {
                return Ok(false);
            }
            let finished = JobState::is_final(state);
            let result_json = match result {
                Some(map) => Some(serde_json::to_string(map)?),
                None => None,
            };
            let finished_at = if finished { Some(now) } else { None };
            self.database.execute(
                "UPDATE commands SET state = ?, result_json = ?, finished_at = ? WHERE id = ?",
                &[
                    SqlValue::text(state),
                    SqlValue::opt_text(result_json),
                    SqlValue::opt_int(finished_at),
                    SqlValue::text(id),
                ],
            )?;
            if !finished {
                return Ok(true);
            }
            let Some(after) = self.get(id)? else {
                return Ok(true);
            };
            NotificationStore::new(&self.database).add(&after, now)?;
            Ok(true)
        })
    }

    /// Records a running job's step if `step` is in [`JobSteps`], the job is still unfinished,
    /// and `step IS NOT ?` (repeating the same step preserves its original `step_at`).
    pub fn set_step(&self, id: &str, step: &str, now: i64) -> Result<(), DatabaseError> {
        if !JobSteps::is_known(step) {
            return Ok(());
        }
        self.database.execute(
            "UPDATE commands SET step = ?, step_at = ? WHERE id = ? AND state IN ('queued', 'running') AND step IS NOT ?",
            &[
                SqlValue::text(step),
                SqlValue::Int(now),
                SqlValue::text(id),
                SqlValue::text(step),
            ],
        )?;
        Ok(())
    }

    /// Deletes finished commands with `finished_at < cutoff`. Returns deleted row count.
    pub fn prune_finished_before(&self, cutoff: i64) -> Result<usize, DatabaseError> {
        self.database.execute(
            "DELETE FROM commands WHERE finished_at IS NOT NULL AND finished_at < ?",
            &[SqlValue::Int(cutoff)],
        )
    }

    /// Looks up a single command by `id`.
    pub fn get(&self, id: &str) -> Result<Option<CommandRow>, DatabaseError> {
        let sql = format!("{SELECT_COLUMNS} WHERE id = ?");
        let rows = self.database.query(&sql, &[SqlValue::text(id)])?;
        Ok(rows.first().map(command_from_row))
    }

    /// Lists recent commands newest-first (`ORDER BY created_at DESC, id DESC`), clamped to `1..=200`.
    pub fn recent(&self, limit: i64) -> Result<Vec<CommandRow>, DatabaseError> {
        let size = limit.clamp(1, Self::MAX_PAGE);
        let sql = format!("{SELECT_COLUMNS} ORDER BY created_at DESC, id DESC LIMIT ?");
        let rows = self.database.query(&sql, &[SqlValue::Int(size)])?;
        Ok(rows.iter().map(command_from_row).collect())
    }

    /// Returns an unfinished `delete` command for `(machine, workload_id)`, if one exists.
    pub fn unfinished_delete(
        &self,
        machine: &str,
        workload_id: &str,
    ) -> Result<Option<CommandRow>, DatabaseError> {
        let sql = format!(
            "{SELECT_COLUMNS} WHERE machine_id = ? AND workload_id = ? AND type = 'delete' \
             AND state IN ('queued', 'running') ORDER BY created_at DESC, id DESC LIMIT 1"
        );
        let rows = self
            .database
            .query(&sql, &[SqlValue::text(machine), SqlValue::text(workload_id)])?;
        Ok(rows.first().map(command_from_row))
    }

    /// Lists all `queued` or `running` commands ordered by `created_at` ascending.
    pub fn unfinished(&self) -> Result<Vec<CommandRow>, DatabaseError> {
        let sql = format!("{SELECT_COLUMNS} WHERE state IN ('queued', 'running') ORDER BY created_at");
        let rows = self.database.query(&sql, &[])?;
        Ok(rows.iter().map(command_from_row).collect())
    }

    /// Returns the newest `bundle_install` or `bundle_uninstall` command for `(machine, workload_id)`.
    pub fn last_bundle_command(
        &self,
        machine: &str,
        workload_id: Option<&str>,
    ) -> Result<Option<CommandRow>, DatabaseError> {
        let sql = format!(
            "{SELECT_COLUMNS} WHERE machine_id = ? AND type IN ('bundle_install', 'bundle_uninstall') \
             AND COALESCE(workload_id, '') = ? ORDER BY created_at DESC, id DESC LIMIT 1"
        );
        let rows = self.database.query(
            &sql,
            &[
                SqlValue::text(machine),
                SqlValue::text(workload_id.unwrap_or("")),
            ],
        )?;
        Ok(rows.first().map(command_from_row))
    }

    /// Returns the kind of unfinished chat bundle command currently going on `(machine, workload_id)`.
    pub fn going_bundle_command(
        &self,
        machine: &str,
        workload_id: Option<&str>,
    ) -> Result<Option<BundleCommandKind>, DatabaseError> {
        let Some(last) = self.last_bundle_command(machine, workload_id)? else {
            return Ok(None);
        };
        if !matches!(last.state.as_str(), "queued" | "running") {
            return Ok(None);
        }
        Ok(BundleCommandKind::from_type(&last.r#type))
    }

    /// Returns `true` when `machine` has a `queued` or `running` `'create'` or `'delete'` command.
    pub fn has_unfinished_order(&self, machine: &str) -> Result<bool, DatabaseError> {
        let rows = self.database.query(
            "SELECT 1 AS found FROM commands WHERE machine_id = ? AND type IN ('create', 'delete') \
             AND state IN ('queued', 'running') LIMIT 1",
            &[SqlValue::text(machine)],
        )?;
        Ok(!rows.is_empty())
    }

    /// Sums `ram_mb` and `disk_gb` across `queued` and `running` `'create'` commands on `machine`.
    pub fn promised(&self, machine: &str) -> Result<PromisedResources, DatabaseError> {
        let rows = self.database.query(
            "SELECT params_json FROM commands WHERE machine_id = ? AND type = 'create' AND state IN ('queued', 'running')",
            &[SqlValue::text(machine)],
        )?;
        let mut total = PromisedResources::default();
        for row in &rows {
            let Some(params) = decode_map(Some(row.string("params_json"))) else {
                continue;
            };
            total.ram_mb += parse_param_i64(&params, "ram_mb");
            total.disk_gb += parse_param_i64(&params, "disk_gb");
        }
        Ok(total)
    }
}

fn parse_param_i64(params: &HashMap<String, String>, key: &str) -> i64 {
    params
        .get(key)
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0)
}

fn decode_map(text: Option<&str>) -> Option<HashMap<String, String>> {
    let raw = text?;
    serde_json::from_str::<HashMap<String, String>>(raw).ok()
}

fn command_from_row(row: &Row) -> CommandRow {
    let result_text = row.optional_string("result_json");
    CommandRow {
        id: row.string_owned("id"),
        machine: row.string_owned("machine_id"),
        workload_id: row.optional_string("workload_id"),
        r#type: row.string_owned("type"),
        state: row.string_owned("state"),
        params: decode_map(Some(row.string("params_json"))).unwrap_or_default(),
        result: decode_map(result_text.as_deref()),
        actor: row.string_owned("actor"),
        created_at: iso_utc(row.int("created_at")),
        finished_at: row.optional_int("finished_at").map(iso_utc),
        step: row.optional_string("step"),
        step_at: row.optional_int("step_at").map(iso_utc),
    }
}
