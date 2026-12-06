//! Append-only sealed VM creator records (`Origins/VmOriginStore.swift` + `RootCore/Origins/VmOrigin.swift`).

use crate::db::{Database, DatabaseError, Row, SqlValue};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use subtle::ConstantTimeEq;

/// Creator channel kind (`VmOriginKind` in `VmOrigin.swift`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VmOriginKind {
    Panel,
    Mcp,
}

impl VmOriginKind {
    pub fn from_raw(raw: &str) -> Option<Self> {
        match raw {
            "panel" => Some(Self::Panel),
            "mcp" => Some(Self::Mcp),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Panel => "panel",
            Self::Mcp => "mcp",
        }
    }
}

/// Creator metadata captured when a VM create is accepted (`VmOriginInput` in `VmOrigin.swift`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VmOriginInput {
    pub kind: VmOriginKind,
    pub actor: String,
    pub person_id: Option<String>,
    pub person_name: Option<String>,
    pub token_id: Option<String>,
    pub token_prefix: Option<String>,
    pub client_name: Option<String>,
    pub client_version: Option<String>,
    pub source_ip: Option<String>,
    pub request_id: Option<String>,
}

impl VmOriginInput {
    pub const MAX_TEXT_CHARS: usize = 64;

    /// Constructs a panel operator creator input.
    pub fn panel(operator_name: impl Into<String>, source_ip: Option<String>) -> Self {
        Self {
            kind: VmOriginKind::Panel,
            actor: operator_name.into(),
            person_id: None,
            person_name: None,
            token_id: None,
            token_prefix: None,
            client_name: None,
            client_version: None,
            source_ip,
            request_id: None,
        }
    }

    /// Strips control characters, trims whitespace, and caps at 64 chars (`None` if empty).
    pub fn clean_client_text(text: Option<&str>) -> Option<String> {
        let raw = text?;
        let cleaned: String = raw.chars().filter(|ch| !ch.is_control()).collect();
        let trimmed = cleaned.trim();
        if trimmed.is_empty() {
            return None;
        }
        Some(trimmed.chars().take(Self::MAX_TEXT_CHARS).collect())
    }
}

/// Stored `vm_origin` row (`VmOriginRecord` in `VmOrigin.swift`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VmOriginRecord {
    pub machine_id: String,
    pub workload_id: String,
    pub input: VmOriginInput,
    pub created_at: Option<i64>,
    pub backfilled: bool,
    pub deleted_at: Option<i64>,
    pub deleted_by: Option<String>,
    pub seal: String,
}

impl VmOriginRecord {
    /// Canonical 14-field UTF-8 byte-length-prefixed string (`<len>:<val>` or `-`, joined by `|`).
    pub fn canonical(&self) -> String {
        let created_str = self.created_at.map(|ts| ts.to_string());
        let backfilled_str = if self.backfilled {
            Some("backfilled")
        } else {
            None
        };
        let fields: [Option<&str>; 14] = [
            Some(self.machine_id.as_str()),
            Some(self.workload_id.as_str()),
            Some(self.input.kind.as_str()),
            Some(self.input.actor.as_str()),
            self.input.person_id.as_deref(),
            self.input.person_name.as_deref(),
            self.input.token_id.as_deref(),
            self.input.token_prefix.as_deref(),
            self.input.client_name.as_deref(),
            self.input.client_version.as_deref(),
            self.input.source_ip.as_deref(),
            self.input.request_id.as_deref(),
            created_str.as_deref(),
            backfilled_str,
        ];
        fields
            .iter()
            .map(|opt| match opt {
                Some(val) => format!("{}:{val}", val.len()),
                None => "-".to_owned(),
            })
            .collect::<Vec<String>>()
            .join("|")
    }
}

/// HMAC seal computation and verification (`VmOriginSeal` in `VmOrigin.swift`).
pub struct VmOriginSeal;

impl VmOriginSeal {
    pub const PURPOSE: &'static str = "vm-origin";
    pub const SEAL_CHARACTERS: usize = 16;
    pub const FINGERPRINT_CHARACTERS: usize = 8;

    /// Computes the 16-char seal prefix over the 14 canonical fields using `sign`.
    pub fn seal<F>(
        machine_id: &str,
        workload_id: &str,
        input: &VmOriginInput,
        created_at: Option<i64>,
        backfilled: bool,
        sign: F,
    ) -> String
    where
        F: Fn(&str) -> String,
    {
        let temp = VmOriginRecord {
            machine_id: machine_id.to_owned(),
            workload_id: workload_id.to_owned(),
            input: input.clone(),
            created_at,
            backfilled,
            deleted_at: None,
            deleted_by: None,
            seal: String::new(),
        };
        sign(&temp.canonical())
            .chars()
            .take(Self::SEAL_CHARACTERS)
            .collect()
    }

    /// Short 8-char seal prefix shown in the UI.
    pub fn fingerprint(seal: &str) -> String {
        seal.chars().take(Self::FINGERPRINT_CHARACTERS).collect()
    }

    /// Constant-time verification of `record.seal` against `sign`.
    pub fn is_intact<F>(record: &VmOriginRecord, sign: F) -> bool
    where
        F: Fn(&str) -> String,
    {
        let expected = Self::seal(
            &record.machine_id,
            &record.workload_id,
            &record.input,
            record.created_at,
            record.backfilled,
            sign,
        );
        let a = expected.as_bytes();
        let b = record.seal.as_bytes();
        let len_eq = a.len().ct_eq(&b.len());
        let rhs = if a.len() == b.len() { b } else { a };
        bool::from(len_eq & a.ct_eq(rhs))
    }
}

/// Compact creator badge embedded on every `WorkloadSummary` (`VmCreatedBy` in `VmOrigin.swift`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VmCreatedBy {
    pub kind: String,
    pub label: String,
    pub fingerprint: Option<String>,
    pub intact: bool,
}

impl VmCreatedBy {
    pub const BACKFILLED_LABEL: &'static str = "admin (recorded afterwards)";

    /// Sentinel for VMs that have no `vm_origin` row (`VmCreatedBy.unknown`).
    pub fn unknown() -> Self {
        Self {
            kind: "unknown".to_owned(),
            label: "unknown origin".to_owned(),
            fingerprint: None,
            intact: true,
        }
    }

    /// Projects [`VmCreatedBy`] from a [`VmOriginRecord`] and its verified `intact` status.
    pub fn from_record(record: &VmOriginRecord, intact: bool) -> Self {
        Self {
            kind: record.input.kind.as_str().to_owned(),
            label: Self::label_for_record(record),
            fingerprint: Some(VmOriginSeal::fingerprint(&record.seal)),
            intact,
        }
    }

    /// Formats the human label (`"Ayu (MCP)"`, `"panel (kurnia)"`, or `"admin (recorded afterwards)"`).
    pub fn label_for_record(record: &VmOriginRecord) -> String {
        if record.backfilled {
            return Self::BACKFILLED_LABEL.to_owned();
        }
        match record.input.kind {
            VmOriginKind::Mcp => {
                let who = record
                    .input
                    .person_name
                    .as_deref()
                    .unwrap_or(record.input.actor.as_str());
                format!("{who} (MCP)")
            }
            VmOriginKind::Panel => format!("panel ({})", record.input.actor),
        }
    }
}

/// A `vm_origin` row paired with whether its HMAC seal verified (`VmOriginRead`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VmOriginRead {
    pub record: VmOriginRecord,
    pub intact: bool,
}

impl VmOriginRead {
    /// Short [`VmCreatedBy`] badge for this origin read.
    pub fn created_by(&self) -> VmCreatedBy {
        VmCreatedBy::from_record(&self.record, self.intact)
    }
}

const ORIGIN_COLUMNS: &str =
    "SELECT machine_id, workload_id, kind, actor, person_id, person_name, token_id, token_prefix, \
     client_name, client_version, source_ip, request_id, created_at, backfilled, deleted_at, deleted_by, seal \
     FROM vm_origin";

/// Append-only VM creator store (`vm_origin` table).
#[derive(Clone)]
pub struct VmOriginStore {
    database: Database,
    sign: Arc<dyn Fn(&str) -> String + Send + Sync>,
}

impl fmt::Debug for VmOriginStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VmOriginStore")
            .field("database", &self.database)
            .finish_non_exhaustive()
    }
}

impl VmOriginStore {
    pub const BACKFILLED_KEY: &'static str = "vm_origin_backfilled_at";
    pub const BACKFILL_ACTOR: &'static str = "admin";

    /// Creates a `VmOriginStore` using `sign` (e.g. `SecretBox::signature(subject, "vm-origin")`).
    pub fn new<F>(database: impl Into<Database>, sign: F) -> Self
    where
        F: Fn(&str) -> String + Send + Sync + 'static,
    {
        Self {
            database: database.into(),
            sign: Arc::new(sign),
        }
    }

    /// Appends a sealed creator record for `(machine, workload)`.
    pub fn record(
        &self,
        machine: &str,
        workload: &str,
        input: &VmOriginInput,
        created_at: Option<i64>,
        backfilled: bool,
    ) -> Result<(), DatabaseError> {
        let seal = VmOriginSeal::seal(machine, workload, input, created_at, backfilled, |s| {
            (self.sign)(s)
        });
        self.database.execute(
            "INSERT INTO vm_origin (machine_id, workload_id, kind, actor, person_id, person_name, token_id, \
             token_prefix, client_name, client_version, source_ip, request_id, created_at, backfilled, seal) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            &[
                SqlValue::text(machine),
                SqlValue::text(workload),
                SqlValue::text(input.kind.as_str()),
                SqlValue::text(&input.actor),
                SqlValue::opt_text(input.person_id.as_deref()),
                SqlValue::opt_text(input.person_name.as_deref()),
                SqlValue::opt_text(input.token_id.as_deref()),
                SqlValue::opt_text(input.token_prefix.as_deref()),
                SqlValue::opt_text(input.client_name.as_deref()),
                SqlValue::opt_text(input.client_version.as_deref()),
                SqlValue::opt_text(input.source_ip.as_deref()),
                SqlValue::opt_text(input.request_id.as_deref()),
                SqlValue::opt_int(created_at),
                SqlValue::Int(i64::from(backfilled)),
                SqlValue::Text(seal),
            ],
        )?;
        Ok(())
    }

    /// Reads and seal-verifies the newest creator record for `(machine, workload)`.
    pub fn get(
        &self,
        machine: &str,
        workload: &str,
    ) -> Result<Option<VmOriginRead>, DatabaseError> {
        let sql = format!(
            "{ORIGIN_COLUMNS} WHERE machine_id = ? AND workload_id = ? ORDER BY id DESC LIMIT 1"
        );
        let rows = self
            .database
            .query(&sql, &[SqlValue::text(machine), SqlValue::text(workload)])?;
        Ok(rows.first().map(|r| self.read_row(r)))
    }

    /// Lists all `VmOriginRead` rows on `machine` ordered by `id` ascending.
    pub fn list_for_machine(&self, machine: &str) -> Result<Vec<VmOriginRead>, DatabaseError> {
        let sql = format!("{ORIGIN_COLUMNS} WHERE machine_id = ? ORDER BY id");
        let rows = self.database.query(&sql, &[SqlValue::text(machine)])?;
        Ok(rows.iter().map(|r| self.read_row(r)).collect())
    }

    /// Returns the newest [`VmCreatedBy`] badge per `workload_id` on `machine`.
    pub fn created_by(&self, machine: &str) -> Result<HashMap<String, VmCreatedBy>, DatabaseError> {
        let mut out = HashMap::new();
        for item in self.list_for_machine(machine)? {
            out.insert(item.record.workload_id.clone(), item.created_by());
        }
        Ok(out)
    }

    /// Records `deleted_at` and `deleted_by` once on the newest un-deleted record for `(machine, workload)`.
    pub fn mark_deleted(
        &self,
        machine: &str,
        workload: &str,
        actor: &str,
        now: i64,
    ) -> Result<(), DatabaseError> {
        self.database.execute(
            "UPDATE vm_origin SET deleted_at = ?, deleted_by = ? \
             WHERE id = (SELECT MAX(id) FROM vm_origin WHERE machine_id = ? AND workload_id = ?) \
             AND deleted_at IS NULL",
            &[
                SqlValue::Int(now),
                SqlValue::text(actor),
                SqlValue::text(machine),
                SqlValue::text(workload),
            ],
        )?;
        Ok(())
    }

    /// One-time startup backfill: seals every existing `workloads` row lacking a `vm_origin` row as
    /// `panel` / `"admin"` (`backfilled = true`, `created_at = None`) and sets `'vm_origin_backfilled_at'`.
    pub fn backfill_once(&self, now: i64) -> Result<usize, DatabaseError> {
        self.database.transaction(|_conn| {
            let done = self.database.query(
                "SELECT 1 AS found FROM settings WHERE key = ?",
                &[SqlValue::text(Self::BACKFILLED_KEY)],
            )?;
            if !done.is_empty() {
                return Ok(0);
            }
            let missing = self.database.query(
                "SELECT machine_id, id FROM workloads \
                 WHERE NOT EXISTS (SELECT 1 FROM vm_origin o WHERE o.machine_id = workloads.machine_id AND o.workload_id = workloads.id) \
                 ORDER BY machine_id, id",
                &[],
            )?;
            let input = VmOriginInput::panel(Self::BACKFILL_ACTOR, None);
            for row in &missing {
                self.record(
                    row.string("machine_id"),
                    row.string("id"),
                    &input,
                    None,
                    true,
                )?;
            }
            self.database.execute(
                "INSERT INTO settings (key, value) VALUES (?, ?)",
                &[
                    SqlValue::text(Self::BACKFILLED_KEY),
                    SqlValue::Text(now.to_string()),
                ],
            )?;
            Ok(missing.len())
        })
    }

    fn read_row(&self, row: &Row) -> VmOriginRead {
        let kind = VmOriginKind::from_raw(row.string("kind")).unwrap_or(VmOriginKind::Panel);
        let input = VmOriginInput {
            kind,
            actor: row.string_owned("actor"),
            person_id: row.optional_string("person_id"),
            person_name: row.optional_string("person_name"),
            token_id: row.optional_string("token_id"),
            token_prefix: row.optional_string("token_prefix"),
            client_name: row.optional_string("client_name"),
            client_version: row.optional_string("client_version"),
            source_ip: row.optional_string("source_ip"),
            request_id: row.optional_string("request_id"),
        };
        let record = VmOriginRecord {
            machine_id: row.string_owned("machine_id"),
            workload_id: row.string_owned("workload_id"),
            input,
            created_at: row.optional_int("created_at"),
            backfilled: row.int("backfilled") == 1,
            deleted_at: row.optional_int("deleted_at"),
            deleted_by: row.optional_string("deleted_by"),
            seal: row.string_owned("seal"),
        };
        let intact = VmOriginSeal::is_intact(&record, |s| (self.sign)(s));
        VmOriginRead { record, intact }
    }
}
