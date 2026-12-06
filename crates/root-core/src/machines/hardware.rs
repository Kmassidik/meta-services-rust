//! Hardware spec report (`HardwareReport`) and helper engine report (`EngineReport`).

use crate::machines::display_name::CpuModelText;
use crate::strict::{InputError, StrictObject};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

const MAX_HARDWARE_ITEMS: usize = 8;
const MAX_CORES: i64 = 100_000;
const MAX_MHZ: i64 = 20_000;
const MAX_DISK_GB: i64 = 100_000_000;
const ENGINE_NAME_MAX_LEN: usize = 32;
const REPORTED_VERSION_MAX_LEN: usize = 32;

fn engine_name_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\A[a-z0-9][a-z0-9-]{0,31}\z").expect("valid engine regex"))
}

fn reported_version_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"\A[A-Za-z0-9][A-Za-z0-9._+-]{0,31}\z").expect("valid version regex")
    })
}

pub(crate) struct ReportedVersion;

impl ReportedVersion {
    pub(crate) fn optional(object: &StrictObject, key: &str) -> Result<Option<String>, InputError> {
        if !object.has(key) {
            return Ok(None);
        }
        object
            .string(key, Some(reported_version_regex()), 1, REPORTED_VERSION_MAX_LEN)
            .map(Some)
    }
}

/// Engine name, optional version (serialized as `null` when absent), and readiness reported by a helper.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineReport {
    pub name: String,
    pub version: Option<String>,
    pub ready: bool,
}

impl EngineReport {
    pub(crate) const KEYS: [&'static str; 3] = ["name", "version", "ready"];

    pub fn new(name: impl Into<String>, version: Option<String>, ready: bool) -> Self {
        Self {
            name: name.into(),
            version,
            ready,
        }
    }

    pub(crate) fn parse(object: &StrictObject) -> Result<Self, InputError> {
        Ok(Self {
            name: object.string("name", Some(engine_name_regex()), 1, ENGINE_NAME_MAX_LEN)?,
            version: ReportedVersion::optional(object, "version")?,
            ready: object.bool("ready")?,
        })
    }
}

/// One kind of physical CPU core (for hybrid big/little architectures or uniform sockets).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoreType {
    pub name: String,
    pub cores: i64,
    #[serde(default, skip_serializing_if = "Option::is_none", alias = "maxMhz")]
    pub max_mhz: Option<i64>,
}

impl CoreType {
    const KEYS: [&'static str; 3] = ["name", "cores", "max_mhz"];

    pub fn new(name: impl Into<String>, cores: i64, max_mhz: Option<i64>) -> Self {
        Self {
            name: name.into(),
            cores,
            max_mhz,
        }
    }

    fn parse(object: &StrictObject) -> Result<Option<Self>, InputError> {
        let raw_name = object.simple_string("name", CpuModelText::MAX_INCOMING)?;
        let cleaned = CpuModelText::clean(&raw_name);
        let cores = object.int("cores", 1..=MAX_CORES)?;
        let max_mhz = if object.has("max_mhz") {
            Some(object.int("max_mhz", 1..=MAX_MHZ)?)
        } else {
            None
        };
        Ok(cleaned.map(|name| Self {
            name,
            cores,
            max_mhz,
        }))
    }
}

/// One physical drive reported by a helper.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Disk {
    pub model: String,
    #[serde(alias = "sizeGb")]
    pub size_gb: i64,
    pub kind: String,
}

impl Disk {
    const KEYS: [&'static str; 3] = ["model", "size_gb", "kind"];
    const KINDS: [&'static str; 3] = ["nvme", "ssd", "hdd"];

    pub fn new(model: impl Into<String>, size_gb: i64, kind: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            size_gb,
            kind: kind.into(),
        }
    }

    fn parse(object: &StrictObject) -> Result<Option<Self>, InputError> {
        let raw_model = object.simple_string("model", CpuModelText::MAX_INCOMING)?;
        let cleaned = CpuModelText::clean(&raw_model);
        let size_gb = object.int("size_gb", 1..=MAX_DISK_GB)?;
        let kind = object.choice("kind", &Self::KINDS)?;
        Ok(cleaned.map(|model| Self {
            model,
            size_gb,
            kind,
        }))
    }
}

/// Optional `hardware` block of a helper's `FactsReport`. Absent parts are omitted from JSON.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HardwareReport {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", alias = "coreTypes")]
    pub core_types: Option<Vec<CoreType>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disks: Option<Vec<Disk>>,
}

impl HardwareReport {
    pub(crate) const KEYS: [&'static str; 3] = ["system", "core_types", "disks"];

    pub fn new(
        system: Option<String>,
        core_types: Option<Vec<CoreType>>,
        disks: Option<Vec<Disk>>,
    ) -> Self {
        Self {
            system,
            core_types,
            disks,
        }
    }

    pub(crate) fn optional(object: &StrictObject, key: &str) -> Result<Option<Self>, InputError> {
        if !object.has(key) {
            return Ok(None);
        }
        let child = object.object(key, &Self::KEYS)?;
        let report = Self::parse(&child)?;
        if report.system.is_none() && report.core_types.is_none() && report.disks.is_none() {
            return Ok(None);
        }
        Ok(Some(report))
    }

    fn parse(object: &StrictObject) -> Result<Self, InputError> {
        Ok(Self {
            system: CpuModelText::optional(object, "system")?,
            core_types: parse_list(object, "core_types", &CoreType::KEYS, CoreType::parse)?,
            disks: parse_list(object, "disks", &Disk::KEYS, Disk::parse)?,
        })
    }
}

fn parse_list<T, F>(
    object: &StrictObject,
    key: &str,
    allowed: &[&str],
    parse_item: F,
) -> Result<Option<Vec<T>>, InputError>
where
    F: Fn(&StrictObject) -> Result<Option<T>, InputError>,
{
    if !object.has(key) {
        return Ok(None);
    }
    let items = object.objects(key, allowed, MAX_HARDWARE_ITEMS)?;
    if items.is_empty() {
        return Err(InputError::new(format!("facts/hardware/{key} must not be empty")));
    }
    let mut kept = Vec::new();
    for item in &items {
        if let Some(parsed) = parse_item(item)? {
            kept.push(parsed);
        }
    }
    if kept.is_empty() {
        return Ok(None);
    }
    Ok(Some(kept))
}
