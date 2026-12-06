//! Sandbox capability facts (`Facts.sandbox`) reported by Linux Firecracker helpers.

use crate::machines::hardware::ReportedVersion;
use crate::strict::{InputError, StrictObject};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::ops::RangeInclusive;
use std::sync::OnceLock;

const MAX_TEMPLATES: usize = 64;
const COUNT_RANGE: RangeInclusive<i64> = 0..=100_000_000;
const MAX_VCPU_RANGE: RangeInclusive<i64> = 1..=100_000;
const MAX_RAM_RANGE: RangeInclusive<i64> = 256..=100_000_000;
const MAX_DISK_RANGE: RangeInclusive<i64> = 512..=100_000_000;
const TEMPLATE_ID_MAX_LEN: usize = 63;
const TEMPLATE_BUILD_MAX_LEN: usize = 32;

fn template_id_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\A[a-z0-9][a-z0-9-]{0,62}\z").expect("template id regex"))
}

fn template_build_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\A[a-z0-9]{1,32}\z").expect("template build regex"))
}

/// Sandbox hypervisor engine name and optional version (`null` when unknown).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxEngine {
    pub name: String,
    pub version: Option<String>,
}

impl SandboxEngine {
    const NAMES: [&'static str; 2] = ["firecracker", "simulated"];
    const KEYS: [&'static str; 2] = ["name", "version"];

    pub fn new(name: impl Into<String>, version: Option<String>) -> Self {
        Self {
            name: name.into(),
            version,
        }
    }

    fn parse(object: &StrictObject) -> Result<Self, InputError> {
        Ok(Self {
            name: object.choice("name", &Self::NAMES)?,
            version: ReportedVersion::optional(object, "version")?,
        })
    }
}

/// Resource booking across active/paused sandboxes on a machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxBooking {
    pub vcpu: i64,
    #[serde(alias = "ramMb")]
    pub ram_mb: i64,
    #[serde(alias = "diskMb")]
    pub disk_mb: i64,
}

impl SandboxBooking {
    const KEYS: [&'static str; 3] = ["vcpu", "ram_mb", "disk_mb"];

    pub fn new(vcpu: i64, ram_mb: i64, disk_mb: i64) -> Self {
        Self {
            vcpu,
            ram_mb,
            disk_mb,
        }
    }

    fn parse(object: &StrictObject) -> Result<Self, InputError> {
        Ok(Self {
            vcpu: object.int("vcpu", COUNT_RANGE)?,
            ram_mb: object.int("ram_mb", COUNT_RANGE)?,
            disk_mb: object.int("disk_mb", COUNT_RANGE)?,
        })
    }
}

/// One sandbox rootfs/snapshot template built on a machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxTemplate {
    pub id: String,
    pub build: String,
    pub ready: bool,
}

impl SandboxTemplate {
    const KEYS: [&'static str; 3] = ["id", "build", "ready"];

    pub fn new(id: impl Into<String>, build: impl Into<String>, ready: bool) -> Self {
        Self {
            id: id.into(),
            build: build.into(),
            ready,
        }
    }

    fn parse(object: &StrictObject) -> Result<Self, InputError> {
        Ok(Self {
            id: object.string("id", Some(template_id_regex()), 1, TEMPLATE_ID_MAX_LEN)?,
            build: object.string("build", Some(template_build_regex()), 1, TEMPLATE_BUILD_MAX_LEN)?,
            ready: object.bool("ready")?,
        })
    }
}

/// Sandbox capacity, active counts, templates, and event cursor reported by a helper.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxFacts {
    pub engine: SandboxEngine,
    #[serde(alias = "maxRunning")]
    pub max_running: i64,
    pub running: i64,
    pub paused: i64,
    #[serde(alias = "maxVcpu")]
    pub max_vcpu: i64,
    #[serde(alias = "maxRamMb")]
    pub max_ram_mb: i64,
    #[serde(alias = "maxDiskMb")]
    pub max_disk_mb: i64,
    pub booked: SandboxBooking,
    pub templates: Vec<SandboxTemplate>,
    pub changes: i64,
}

impl SandboxFacts {
    pub(crate) const KEYS: [&'static str; 10] = [
        "engine",
        "max_running",
        "running",
        "paused",
        "max_vcpu",
        "max_ram_mb",
        "max_disk_mb",
        "booked",
        "templates",
        "changes",
    ];

    pub(crate) fn parse(object: &StrictObject) -> Result<Self, InputError> {
        let engine = SandboxEngine::parse(&object.object("engine", &SandboxEngine::KEYS)?)?;
        let booked = SandboxBooking::parse(&object.object("booked", &SandboxBooking::KEYS)?)?;
        let templates = object
            .objects("templates", &SandboxTemplate::KEYS, MAX_TEMPLATES)?
            .iter()
            .map(SandboxTemplate::parse)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            engine,
            max_running: object.int("max_running", COUNT_RANGE)?,
            running: object.int("running", COUNT_RANGE)?,
            paused: object.int("paused", COUNT_RANGE)?,
            max_vcpu: object.int("max_vcpu", MAX_VCPU_RANGE)?,
            max_ram_mb: object.int("max_ram_mb", MAX_RAM_RANGE)?,
            max_disk_mb: object.int("max_disk_mb", MAX_DISK_RANGE)?,
            booked,
            templates,
            changes: object.int("changes", COUNT_RANGE)?,
        })
    }
}
