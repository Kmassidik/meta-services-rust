//! Agent enrollment/heartbeat bodies and operator workload requests (`Requests.swift`).

use crate::cpu_settings::CpuSettings;
use crate::gpu_limit::GpuBooking;
use crate::images::{ image_id_regex, ImageCatalog };
use crate::machines::display_name::CpuModelText;
use crate::machines::hardware::{EngineReport, HardwareReport, ReportedVersion};
use crate::machines::sandbox_facts::SandboxFacts;
use crate::machines::stopped_reason::StoppedReasonReport;
use crate::net::Ipv4;
use crate::strict::{Ids, InputError, StrictObject};
use crate::update::AgentBuild;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::OnceLock;

fn compute_cap_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\A[0-9]{1,2}\.[0-9]{1,2}\z").expect("compute capability regex"))
}

fn driver_version_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"\A[0-9A-Za-z][0-9A-Za-z.-]{0,31}\z").expect("driver version regex")
    })
}

fn problem_code_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\A[a-z0-9_]{1,64}\z").expect("problem code regex"))
}

/// Agent self-enrollment request body (`POST /v1/enroll`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnrollRequest {
    pub enrollment_token: String,
    pub name: String,
}

impl EnrollRequest {
    pub fn parse(body: &[u8]) -> Result<Self, InputError> {
        let object = StrictObject::from_slice(body, &["enrollment_token", "name"])?;
        Ok(Self {
            enrollment_token: object.string("enrollment_token", None, 16, 256)?,
            name: object.id("name")?,
        })
    }
}

/// GPU device details reported in `FactsReport.gpu` (supports both `memory_mb` and legacy `memoryMb`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuInfo {
    pub vendor: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none", alias = "memoryMb")]
    pub memory_mb: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub architecture: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", alias = "computeCapability")]
    pub compute_capability: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", alias = "driverVersion")]
    pub driver_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", alias = "maxClockMhz")]
    pub max_clock_mhz: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none", alias = "usesSystemMemory")]
    pub uses_system_memory: Option<bool>,
}

impl GpuInfo {
    pub(crate) const KEYS: [&'static str; 8] = [
        "vendor",
        "model",
        "memory_mb",
        "architecture",
        "compute_capability",
        "driver_version",
        "max_clock_mhz",
        "uses_system_memory",
    ];

    pub fn new(vendor: impl Into<String>, model: impl Into<String>, memory_mb: Option<i64>) -> Self {
        Self {
            vendor: vendor.into(),
            model: model.into(),
            memory_mb,
            architecture: None,
            compute_capability: None,
            driver_version: None,
            max_clock_mhz: None,
            uses_system_memory: None,
        }
    }

    pub(crate) fn parse(item: &StrictObject) -> Result<Self, InputError> {
        let vendor = item.simple_string("vendor", 100)?;
        let model = item.simple_string("model", 200)?;
        let memory_mb = if item.has("memory_mb") {
            Some(item.int("memory_mb", 0..=100_000_000)?)
        } else {
            None
        };
        let architecture = if item.has("architecture") {
            CpuModelText::clean(&item.simple_string("architecture", 32)?)
        } else {
            None
        };
        let compute_capability = if item.has("compute_capability") {
            Some(item.string("compute_capability", Some(compute_cap_regex()), 0, 5)?)
        } else {
            None
        };
        let driver_version = if item.has("driver_version") {
            Some(item.string("driver_version", Some(driver_version_regex()), 1, 32)?)
        } else {
            None
        };
        let max_clock_mhz = if item.has("max_clock_mhz") {
            Some(item.int("max_clock_mhz", 1..=20_000)?)
        } else {
            None
        };
        let uses_system_memory = if item.has("uses_system_memory") {
            Some(item.bool("uses_system_memory")?)
        } else {
            None
        };
        Ok(Self {
            vendor,
            model,
            memory_mb,
            architecture,
            compute_capability,
            driver_version,
            max_clock_mhz,
            uses_system_memory,
        })
    }
}

/// Host-level setup blocker reported by an agent in `FactsReport.problems`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostProblem {
    pub code: String,
    pub message: String,
    pub fix: String,
}

impl HostProblem {
    pub fn new(code: impl Into<String>, message: impl Into<String>, fix: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            fix: fix.into(),
        }
    }
}

/// Capabilities reported by a machine's helper (deserializes both `snake_case` and legacy `camelCase`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    pub vm: bool,
    pub container: bool,
    #[serde(alias = "gpuInVm")]
    pub gpu_in_vm: bool,
    #[serde(alias = "gpuInContainer")]
    pub gpu_in_container: bool,
    #[serde(default, alias = "gpuMemoryLimit")]
    pub gpu_memory_limit: bool,
    #[serde(default = "CpuSettings::default_models", alias = "cpuModels")]
    pub cpu_models: Vec<String>,
    #[serde(default, alias = "cpuTopology")]
    pub cpu_topology: bool,
    #[serde(default, alias = "cpuFlags")]
    pub cpu_flags: Vec<String>,
    #[serde(default, alias = "cpuLimit")]
    pub cpu_limit: bool,
    #[serde(default)]
    pub terminal: bool,
    #[serde(default)]
    pub sandbox: bool,
    #[serde(default)]
    pub security: bool,
}

impl Capabilities {
    pub fn basic(vm: bool, container: bool, gpu_in_vm: bool, gpu_in_container: bool) -> Self {
        Self {
            vm,
            container,
            gpu_in_vm,
            gpu_in_container,
            gpu_memory_limit: false,
            cpu_models: CpuSettings::default_models(),
            cpu_topology: false,
            cpu_flags: Vec::new(),
            cpu_limit: false,
            terminal: false,
            sandbox: false,
            security: false,
        }
    }
}

/// Machine hardware, capacity, capability, and engine facts from a heartbeat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FactsReport {
    pub os: String,
    pub arch: String,
    pub cpu_cores: i64,
    pub ram_total_mb: i64,
    pub disk_total_gb: i64,
    pub free_ram_mb: i64,
    pub free_disk_gb: i64,
    pub gpu: Vec<GpuInfo>,
    pub capabilities: Capabilities,
    pub problems: Vec<HostProblem>,
    pub agent_version: Option<String>,
    pub engine: Option<EngineReport>,
    pub agent_build: Option<String>,
    pub cpu_model: Option<String>,
    pub hardware: Option<HardwareReport>,
    pub sandbox: Option<SandboxFacts>,
}

impl FactsReport {
    pub const MAX_GPUS: usize = 16;
    pub const MAX_PROBLEMS: usize = 20;
    pub(crate) const KEYS: [&'static str; 16] = [
        "os",
        "arch",
        "cpu_cores",
        "cpu_model",
        "hardware",
        "ram_total_mb",
        "disk_total_gb",
        "free_ram_mb",
        "free_disk_gb",
        "gpu",
        "capabilities",
        "problems",
        "agent_version",
        "engine",
        "agent_build",
        "sandbox",
    ];
    const CAP_KEYS: [&'static str; 17] = [
        "vm",
        "container",
        "gpu_in_vm",
        "gpu_in_container",
        "gpu_memory_limit",
        "terminal",
        "cpu_models",
        "cpu_topology",
        "cpu_flags",
        "cpu_limit",
        "sandbox",
        "security",
        "gpuInVm",
        "gpuInContainer",
        "gpuMemoryLimit",
        "cpuTopology",
        "cpuLimit",
    ];

    pub(crate) fn parse(object: &StrictObject) -> Result<Self, InputError> {
        let caps = object.object("capabilities", &Self::CAP_KEYS)?;
        let capabilities = parse_capabilities(&caps)?;
        let gpu = object
            .objects("gpu", &GpuInfo::KEYS, Self::MAX_GPUS)?
            .iter()
            .map(GpuInfo::parse)
            .collect::<Result<Vec<_>, _>>()?;
        let problems = if object.has("problems") {
            object
                .objects("problems", &["code", "message", "fix"], Self::MAX_PROBLEMS)?
                .iter()
                .map(parse_problem)
                .collect::<Result<Vec<_>, _>>()?
        } else {
            Vec::new()
        };
        let engine = if object.has("engine") {
            Some(EngineReport::parse(&object.object("engine", &EngineReport::KEYS)?)?)
        } else {
            None
        };
        let sandbox_facts = if object.has("sandbox") {
            Some(SandboxFacts::parse(&object.object("sandbox", &SandboxFacts::KEYS)?)?)
        } else {
            None
        };
        Ok(Self {
            os: object.choice("os", &["macos", "linux", "windows"])?,
            arch: object.choice("arch", &["arm64", "aarch64", "x86_64"])?,
            cpu_cores: object.int("cpu_cores", 1..=100_000)?,
            cpu_model: CpuModelText::optional(object, "cpu_model")?,
            hardware: HardwareReport::optional(object, "hardware")?,
            ram_total_mb: object.int("ram_total_mb", 1..=100_000_000)?,
            disk_total_gb: object.int("disk_total_gb", 1..=100_000_000)?,
            free_ram_mb: object.int("free_ram_mb", 0..=100_000_000)?,
            free_disk_gb: object.int("free_disk_gb", 0..=100_000_000)?,
            gpu,
            sandbox: capabilities.sandbox.then_some(sandbox_facts).flatten(),
            capabilities,
            problems,
            agent_version: ReportedVersion::optional(object, "agent_version")?,
            engine,
            agent_build: AgentBuild::optional(object, "agent_build")?,
        })
    }
}

fn parse_capabilities(caps: &StrictObject) -> Result<Capabilities, InputError> {
    // Helpers in the field spell some keys camelCase (`gpuInVm`); accept both.
    let bool_any = |snake: &str, camel: &str| -> Result<bool, InputError> {
        if caps.has(snake) {
            caps.bool(snake)
        } else if caps.has(camel) {
            caps.bool(camel)
        } else {
            Ok(false)
        }
    };
    Ok(Capabilities {
        vm: caps.bool("vm")?,
        container: caps.bool("container")?,
        gpu_in_vm: bool_any("gpu_in_vm", "gpuInVm")?,
        gpu_in_container: bool_any("gpu_in_container", "gpuInContainer")?,
        gpu_memory_limit: bool_any("gpu_memory_limit", "gpuMemoryLimit")?,
        cpu_models: if caps.has("cpu_models") {
            CpuSettings::offered_models(caps)?
        } else {
            CpuSettings::default_models()
        },
        cpu_topology: bool_any("cpu_topology", "cpuTopology")?,
        cpu_flags: if caps.has("cpu_flags") {
            CpuSettings::offered_flags(caps)?
        } else {
            Vec::new()
        },
        cpu_limit: bool_any("cpu_limit", "cpuLimit")?,
        terminal: opt_bool(caps, "terminal")?,
        sandbox: opt_bool(caps, "sandbox")?,
        security: opt_bool(caps, "security")?,
    })
}

fn opt_bool(obj: &StrictObject, key: &str) -> Result<bool, InputError> {
    if obj.has(key) {
        obj.bool(key)
    } else {
        Ok(false)
    }
}

fn parse_problem(item: &StrictObject) -> Result<HostProblem, InputError> {
    Ok(HostProblem {
        code: item.string("code", Some(problem_code_regex()), 1, 64)?,
        message: item.string("message", None, 1, 300)?,
        fix: item.simple_string("fix", 500)?,
    })
}

/// Per-workload status entry inside a helper's `HeartbeatRequest`.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkloadReport {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub state: String,
    pub cpu: i64,
    pub ram_mb: i64,
    pub disk_gb: i64,
    pub gpu_mode: String,
    pub address: Option<String>,
    pub bundle_version: Option<String>,
    pub stopped_reason: Option<StoppedReasonReport>,
    pub init_mode: Option<String>,
    pub gpu_memory_gb: Option<i64>,
}

impl WorkloadReport {
    pub const MAX_PER_MACHINE: usize = 1000;
    pub(crate) const KEYS: [&'static str; 13] = [
        "id",
        "name",
        "kind",
        "state",
        "cpu",
        "ram_mb",
        "disk_gb",
        "gpu_mode",
        "address",
        "bundle_version",
        "stopped_reason",
        "init_mode",
        "gpu_memory_gb",
    ];

    pub(crate) fn parse(object: &StrictObject) -> Result<Self, InputError> {
        let state = object.choice("state", &["provisioning", "running", "stopped", "failed", "deleting"])?;
        let parsed_reason = if object.has("stopped_reason") {
            Some(StoppedReasonReport::parse(&object.object("stopped_reason", &StoppedReasonReport::KEYS)?)?)
        } else {
            None
        };
        let keep_reason = matches!(state.as_str(), "stopped" | "failed");
        let init_mode = if object.has("init_mode") {
            Some(object.choice("init_mode", &["systemd", "plain"])?)
        } else {
            None
        };
        let gpu_memory_gb = if object.has("gpu_memory_gb") {
            Some(object.int("gpu_memory_gb", GpuBooking::ALLOWED_GB)?)
        } else {
            None
        };
        Ok(Self {
            id: object.id("id")?,
            name: object.id("name")?,
            kind: object.choice("kind", &["vm", "container"])?,
            state,
            cpu: object.int("cpu", 1..=100_000)?,
            ram_mb: object.int("ram_mb", 1..=100_000_000)?,
            disk_gb: object.int("disk_gb", 1..=100_000_000)?,
            gpu_mode: object.choice("gpu_mode", &["none", "container", "passthrough"])?,
            address: object.optional_string("address", 255)?,
            bundle_version: parse_optional_semver(object, "bundle_version")?,
            stopped_reason: keep_reason.then_some(parsed_reason).flatten(),
            init_mode,
            gpu_memory_gb,
        })
    }
}

/// Full helper heartbeat payload (`POST /v1/heartbeat`).
#[derive(Debug, Clone, PartialEq)]
pub struct HeartbeatRequest {
    pub facts: FactsReport,
    pub workloads: Vec<WorkloadReport>,
    pub bundle_version: Option<String>,
    pub agent_port: Option<i64>,
}

impl HeartbeatRequest {
    pub fn parse(body: &[u8]) -> Result<Self, InputError> {
        let object = StrictObject::from_slice(
            body,
            &["facts", "workloads", "bundle_version", "agent_port"],
        )?;
        let agent_port = if object.has("agent_port") {
            Some(object.int("agent_port", 1..=65535)?)
        } else {
            None
        };
        let facts = FactsReport::parse(&object.object("facts", &FactsReport::KEYS)?)?;
        let workloads = object
            .objects("workloads", &WorkloadReport::KEYS, WorkloadReport::MAX_PER_MACHINE)?
            .iter()
            .map(WorkloadReport::parse)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            facts,
            workloads,
            bundle_version: parse_optional_semver(&object, "bundle_version")?,
            agent_port,
        })
    }
}

fn parse_optional_semver(object: &StrictObject, key: &str) -> Result<Option<String>, InputError> {
    let Some(text) = object.optional_string(key, 32)? else {
        return Ok(None);
    };
    if !Ids::is_semver(&text) {
        return Err(InputError::new("bundle_version must look like 1.2.3"));
    }
    Ok(Some(text))
}

/// Operator request creating an enrollment token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateEnrollmentRequest {
    pub name: String,
    pub expected_ip: Option<String>,
}

impl CreateEnrollmentRequest {
    pub fn parse(body: &[u8]) -> Result<Self, InputError> {
        let object = StrictObject::from_slice(body, &["name", "ip"])?;
        let name = object.id("name")?;
        let expected_ip = object.optional_string("ip", 15)?;
        let valid_ip = expected_ip.as_deref().map_or(true, Ipv4::is_valid);
        if !valid_ip {
            return Err(InputError::new("ip is not a valid IPv4 address"));
        }
        Ok(Self { name, expected_ip })
    }
}

/// Validated operator workload creation request (`POST /api/workloads`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateWorkloadOperatorRequest {
    pub name: String,
    pub kind: String,
    pub cpu: i64,
    pub ram_mb: i64,
    pub disk_gb: i64,
    pub gpu_mode: String,
    pub machine: Option<String>,
    pub bundle: String,
    pub gpu_memory_gb: Option<i64>,
    pub cpu_sockets: Option<i64>,
    pub cpu_type: Option<String>,
    pub cpu_flags: Option<HashMap<String, String>>,
    pub cpu_limit_percent: Option<i64>,
}

impl CreateWorkloadOperatorRequest {
    const ALLOWED_KEYS: [&'static str; 13] = [
        "name",
        "kind",
        "cpu",
        "ram_mb",
        "disk_gb",
        "gpu_mode",
        "machine",
        "bundle",
        "gpu_memory_gb",
        "cpu_sockets",
        "cpu_type",
        "cpu_flags",
        "cpu_limit_percent",
    ];

    pub fn parse(body: &[u8]) -> Result<Self, InputError> {
        let object = StrictObject::from_slice(body, &Self::ALLOWED_KEYS)?;
        let name = object.id("name")?;
        let kind = object.choice("kind", &["vm", "container"])?;
        let cpu = object.int("cpu", 1..=64)?;
        let ram_mb = object.int("ram_mb", 512..=1_048_576)?;
        let disk_gb = object.int("disk_gb", 1..=100_000)?;
        let gpu_mode = if object.has("gpu_mode") {
            object.choice("gpu_mode", &["none", "container", "passthrough"])?
        } else {
            "none".to_string()
        };
        let machine = if object.has("machine") {
            Some(object.id("machine")?)
        } else {
            None
        };
        let bundle = if object.has("bundle") {
            known_bundle(&object)?
        } else {
            ImageCatalog::BLANK_ID.to_string()
        };
        let gpu_memory_gb = if object.has("gpu_memory_gb") {
            Some(object.int("gpu_memory_gb", GpuBooking::ALLOWED_GB)?)
        } else {
            None
        };
        if gpu_memory_gb.is_some() && gpu_mode != "container" {
            return Err(InputError::new(
                "gpu_memory_gb can only be set when gpu_mode is container",
            ));
        }
        Ok(Self {
            name,
            cpu_sockets: CpuSettings::sockets(&object, &kind, cpu)?,
            cpu_type: CpuSettings::cpu_type(&object, &kind)?,
            cpu_flags: CpuSettings::flags(&object, &kind)?,
            cpu_limit_percent: CpuSettings::limit_percent(&object, &kind, cpu)?,
            kind,
            cpu,
            ram_mb,
            disk_gb,
            gpu_mode,
            machine,
            bundle,
            gpu_memory_gb,
        })
    }

    pub fn placed(&self, machine: impl Into<String>) -> Self {
        let mut next = self.clone();
        next.machine = Some(machine.into());
        next
    }
}

fn known_bundle(object: &StrictObject) -> Result<String, InputError> {
    let id = object.string("bundle", Some(image_id_regex()), 1, 32)?;
    if ImageCatalog::entry(&id, ImageCatalog::entries()).is_none() {
        return Err(InputError::new("bundle is not one of the listed images"));
    }
    Ok(id)
}

/// Explicit `{"confirm": true}` body required for destructive actions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmRequest;

impl ConfirmRequest {
    pub fn parse(body: &[u8]) -> Result<Self, InputError> {
        let object = StrictObject::from_slice(body, &["confirm"])?;
        if !object.bool("confirm")? {
            return Err(InputError::new("confirm must be true"));
        }
        Ok(Self)
    }
}

#[cfg(test)]
#[path = "requests_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "hardware_tests.rs"]
mod hardware_tests;
