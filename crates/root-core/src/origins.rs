//! Sealed creator origin records (`VmOrigin`) for VMs and containers.

use serde::ser::SerializeStruct;
use serde::{Deserialize, Serialize, Serializer};
use std::collections::HashMap;
use subtle::ConstantTimeEq;

/// Channel through which a workload was requested.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VmOriginKind {
    Panel,
    Mcp,
}

impl VmOriginKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Panel => "panel",
            Self::Mcp => "mcp",
        }
    }

    pub fn from_str_opt(raw: &str) -> Option<Self> {
        match raw {
            "panel" => Some(Self::Panel),
            "mcp" => Some(Self::Mcp),
            _ => None,
        }
    }
}

/// Creator metadata captured when the parent accepts a workload creation request.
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
    pub const MAX_TEXT_CHARACTERS: usize = 64;
    pub const PARAM_KEYS: [&'static str; 10] = [
        "origin_kind",
        "origin_actor",
        "origin_person_id",
        "origin_person",
        "origin_token_id",
        "origin_token_prefix",
        "origin_client_name",
        "origin_client_version",
        "origin_ip",
        "origin_request",
    ];

    pub fn new(kind: VmOriginKind, actor: impl Into<String>) -> Self {
        Self {
            kind,
            actor: actor.into(),
            person_id: None,
            person_name: None,
            token_id: None,
            token_prefix: None,
            client_name: None,
            client_version: None,
            source_ip: None,
            request_id: None,
        }
    }

    pub fn panel(operator_name: impl Into<String>, source_ip: Option<String>) -> Self {
        let mut input = Self::new(VmOriginKind::Panel, operator_name);
        input.source_ip = source_ip;
        input
    }

    /// Strips control characters, trims whitespace, and caps at 64 characters; `None` if empty.
    pub fn clean_client_text(text: Option<&str>) -> Option<String> {
        let raw = text?;
        let printable: String = raw.chars().filter(|c| !c.is_control()).collect();
        let trimmed = printable.trim();
        if trimmed.is_empty() {
            return None;
        }
        Some(trimmed.chars().take(Self::MAX_TEXT_CHARACTERS).collect())
    }

    pub fn to_params(&self) -> HashMap<String, String> {
        let pairs: [(&str, Option<&str>); 10] = [
            ("origin_kind", Some(self.kind.as_str())),
            ("origin_actor", Some(self.actor.as_str())),
            ("origin_person_id", self.person_id.as_deref()),
            ("origin_person", self.person_name.as_deref()),
            ("origin_token_id", self.token_id.as_deref()),
            ("origin_token_prefix", self.token_prefix.as_deref()),
            ("origin_client_name", self.client_name.as_deref()),
            ("origin_client_version", self.client_version.as_deref()),
            ("origin_ip", self.source_ip.as_deref()),
            ("origin_request", self.request_id.as_deref()),
        ];
        let mut out = HashMap::new();
        for (key, value) in pairs {
            if let Some(val) = value {
                out.insert(key.to_string(), val.to_string());
            }
        }
        out
    }

    pub fn from_params(params: &HashMap<String, String>) -> Option<Self> {
        let kind = params.get("origin_kind").and_then(|s| VmOriginKind::from_str_opt(s))?;
        let actor = params.get("origin_actor")?.clone();
        Some(Self {
            kind,
            actor,
            person_id: params.get("origin_person_id").cloned(),
            person_name: params.get("origin_person").cloned(),
            token_id: params.get("origin_token_id").cloned(),
            token_prefix: params.get("origin_token_prefix").cloned(),
            client_name: params.get("origin_client_name").cloned(),
            client_version: params.get("origin_client_version").cloned(),
            source_ip: params.get("origin_ip").cloned(),
            request_id: params.get("origin_request").cloned(),
        })
    }
}

/// Stored creator record for one VM/workload. Deletion fields are outside the seal.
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
    pub fn new(
        machine_id: impl Into<String>,
        workload_id: impl Into<String>,
        input: VmOriginInput,
        created_at: Option<i64>,
        backfilled: bool,
        seal: impl Into<String>,
    ) -> Self {
        Self {
            machine_id: machine_id.into(),
            workload_id: workload_id.into(),
            input,
            created_at,
            backfilled,
            deleted_at: None,
            deleted_by: None,
            seal: seal.into(),
        }
    }

    /// Fixed-order 14-field canonical string: `<utf8_bytes>:<val>` or `-`, joined by `|`.
    pub fn canonical(&self) -> String {
        let created_str = self.created_at.map(|ts| ts.to_string());
        let backfilled_str = self.backfilled.then_some("backfilled");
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
                None => "-".to_string(),
            })
            .collect::<Vec<_>>()
            .join("|")
    }
}

/// Keyed HMAC sealing and constant-time integrity checks for `VmOriginRecord`.
pub struct VmOriginSeal;

impl VmOriginSeal {
    pub const PURPOSE: &'static str = "vm-origin";
    pub const SEAL_CHARACTERS: usize = 16;
    pub const FINGERPRINT_CHARACTERS: usize = 8;

    pub fn seal<F>(
        machine_id: &str,
        workload_id: &str,
        input: &VmOriginInput,
        created_at: Option<i64>,
        backfilled: bool,
        sign: F,
    ) -> String
    where
        F: FnOnce(&str) -> String,
    {
        let record = VmOriginRecord::new(machine_id, workload_id, input.clone(), created_at, backfilled, "");
        sign(&record.canonical())
            .chars()
            .take(Self::SEAL_CHARACTERS)
            .collect()
    }

    pub fn fingerprint(seal: &str) -> String {
        seal.chars().take(Self::FINGERPRINT_CHARACTERS).collect()
    }

    pub fn is_intact<F>(record: &VmOriginRecord, sign: F) -> bool
    where
        F: FnOnce(&str) -> String,
    {
        let expected = Self::seal(
            &record.machine_id,
            &record.workload_id,
            &record.input,
            record.created_at,
            record.backfilled,
            sign,
        );
        if expected.len() != record.seal.len() {
            return false;
        }
        bool::from(expected.as_bytes().ct_eq(record.seal.as_bytes()))
    }
}

/// Compact creator badge attached to every workload summary.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct VmCreatedBy {
    pub kind: String,
    pub label: String,
    pub fingerprint: Option<String>,
    pub intact: bool,
}

impl Serialize for VmCreatedBy {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut box_ = serializer.serialize_struct("VmCreatedBy", 4)?;
        box_.serialize_field("kind", &self.kind)?;
        box_.serialize_field("label", &self.label)?;
        box_.serialize_field("fingerprint", &self.fingerprint)?;
        box_.serialize_field("intact", &self.intact)?;
        box_.end()
    }
}

impl VmCreatedBy {
    pub const BACKFILLED_LABEL: &'static str = "admin (recorded afterwards)";

    pub fn unknown() -> Self {
        Self {
            kind: "unknown".to_string(),
            label: "unknown origin".to_string(),
            fingerprint: None,
            intact: true,
        }
    }

    pub fn from_record(record: &VmOriginRecord, intact: bool) -> Self {
        Self {
            kind: record.input.kind.as_str().to_string(),
            label: Self::label_of_record(record),
            fingerprint: Some(VmOriginSeal::fingerprint(&record.seal)),
            intact,
        }
    }

    pub fn label_of_record(record: &VmOriginRecord) -> String {
        if record.backfilled {
            return Self::BACKFILLED_LABEL.to_string();
        }
        Self::label_of_input(&record.input)
    }

    pub fn label_of_input(input: &VmOriginInput) -> String {
        match input.kind {
            VmOriginKind::Mcp => {
                let who = input.person_name.as_deref().unwrap_or(&input.actor);
                format!("{who} (MCP)")
            }
            VmOriginKind::Panel => format!("panel ({})", input.actor),
        }
    }

    pub fn client_text(input: &VmOriginInput) -> Option<String> {
        let name = input.client_name.as_deref()?;
        match input.client_version.as_deref() {
            Some(ver) => Some(format!("{name} {ver}")),
            None => Some(name.to_string()),
        }
    }
}

#[cfg(test)]
#[path = "origins_tests.rs"]
mod tests;
