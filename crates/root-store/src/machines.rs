//! Machine models, state derivation, and `MachineStore` (`Machines/MachineModels.swift` + `MachineStore.swift`).

mod store;
#[cfg(test)]
mod report_tests;
#[cfg(test)]
mod tests;

pub use store::MachineStore;

use crate::apps::AppRecord;
use crate::db::DatabaseError;
use crate::gpu_booking::GpuBookingSummary;
use crate::machine_settings::MachineSettings;
use crate::origins::VmCreatedBy;
use serde::{Deserialize, Serialize};
use thiserror::Error;

const MAX_CPU_MODEL_CHARS: usize = 120;

fn default_cpu_models() -> Vec<String> {
    vec!["host".to_owned()]
}

/// Cleans hardware/CPU strings (`CpuModelText.clean` in Swift): whitespace becomes `' '`,
/// control/format/private-use chars are stripped, runs of spaces collapse, capped at 120 chars.
pub fn clean_cpu_text(raw: &str) -> Option<String> {
    let filtered: String = raw
        .chars()
        .map(|ch| if ch.is_whitespace() { ' ' } else { ch })
        .filter(|&ch| is_printable_hw_char(ch))
        .collect();
    let collapsed = filtered.split_whitespace().collect::<Vec<&str>>().join(" ");
    let capped: String = collapsed.chars().take(MAX_CPU_MODEL_CHARS).collect();
    let trimmed = capped.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.to_owned())
}

fn is_printable_hw_char(ch: char) -> bool {
    !ch.is_control()
        && !matches!(
            ch,
            '\u{00ad}'
                | '\u{200b}'..='\u{200f}'
                | '\u{202a}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{feff}'
                | '\u{e000}'..='\u{f8ff}'
                | '\u{f0000}'..='\u{ffffd}'
                | '\u{100000}'..='\u{10fffd}'
        )
}

/// GPU card facts (`GpuInfo` in `Requests.swift`; absent optional fields are omitted in JSON).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuInfo {
    pub vendor: String,
    pub model: String,
    #[serde(default, alias = "memoryMb", skip_serializing_if = "Option::is_none")]
    pub memory_mb: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub architecture: Option<String>,
    #[serde(default, alias = "computeCapability", skip_serializing_if = "Option::is_none")]
    pub compute_capability: Option<String>,
    #[serde(default, alias = "driverVersion", skip_serializing_if = "Option::is_none")]
    pub driver_version: Option<String>,
    #[serde(default, alias = "maxClockMhz", skip_serializing_if = "Option::is_none")]
    pub max_clock_mhz: Option<i64>,
    #[serde(default, alias = "usesSystemMemory", skip_serializing_if = "Option::is_none")]
    pub uses_system_memory: Option<bool>,
}

/// Host problem reported in helper facts (`HostProblem` in `Requests.swift`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostProblem {
    pub code: String,
    pub message: String,
    pub fix: String,
}

/// Helper capabilities (`Capabilities` in `Requests.swift`).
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
    #[serde(default = "default_cpu_models", alias = "cpuModels")]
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

/// Engine metadata (`EngineReport` in `EngineReport.swift`; `version` encodes as `null` when `None`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineReport {
    pub name: String,
    pub version: Option<String>,
    pub ready: bool,
}

/// One CPU core group inside [`HardwareReport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoreType {
    pub name: String,
    pub cores: i64,
    #[serde(default, alias = "maxMhz", skip_serializing_if = "Option::is_none")]
    pub max_mhz: Option<i64>,
}

/// One physical drive inside [`HardwareReport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskReport {
    pub model: String,
    #[serde(alias = "sizeGb")]
    pub size_gb: i64,
    pub kind: String,
}

/// Optional machine hardware inventory (`HardwareReport` in `HardwareReport.swift`; absent fields omitted).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct HardwareReport {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system: Option<String>,
    #[serde(default, alias = "coreTypes", skip_serializing_if = "Option::is_none")]
    pub core_types: Option<Vec<CoreType>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disks: Option<Vec<DiskReport>>,
}

impl HardwareReport {
    /// Cleans system/core/disk strings and returns `None` when nothing remains.
    pub fn sanitized(&self) -> Option<Self> {
        let system = self.system.as_deref().and_then(clean_cpu_text);
        let core_types = clean_non_empty(self.core_types.as_deref(), |c| {
            Some(CoreType {
                name: clean_cpu_text(&c.name)?,
                cores: c.cores,
                max_mhz: c.max_mhz,
            })
        });
        let disks = clean_non_empty(self.disks.as_deref(), |d| {
            Some(DiskReport {
                model: clean_cpu_text(&d.model)?,
                size_gb: d.size_gb,
                kind: d.kind.clone(),
            })
        });
        if system.is_none() && core_types.is_none() && disks.is_none() {
            return None;
        }
        Some(Self { system, core_types, disks })
    }
}

fn clean_non_empty<T, F: Fn(&T) -> Option<T>>(items: Option<&[T]>, map: F) -> Option<Vec<T>> {
    let kept: Vec<T> = items?.iter().filter_map(map).collect();
    if kept.is_empty() { None } else { Some(kept) }
}

/// Sandbox engine reported in [`SandboxFacts`] (`version` encodes as `null` when `None`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxEngine {
    pub name: String,
    pub version: Option<String>,
}

/// Sandbox resource booking reported in [`SandboxFacts`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxBooking {
    pub vcpu: i64,
    #[serde(alias = "ramMb")]
    pub ram_mb: i64,
    #[serde(alias = "diskMb")]
    pub disk_mb: i64,
}

/// One sandbox template reported in [`SandboxFacts`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxTemplate {
    pub id: String,
    pub build: String,
    pub ready: bool,
}

/// Helper sandbox capacity facts (`SandboxFacts` in `SandboxFacts.swift`).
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

/// Reason a VM or container stopped unexpectedly (`StoppedReasonReport` in `StoppedReasonReport.swift`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoppedReasonReport {
    #[serde(default, alias = "exitCode")]
    pub exit_code: Option<i64>,
    #[serde(default, alias = "logTail")]
    pub log_tail: String,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default, alias = "usedGb")]
    pub used_gb: Option<f64>,
    #[serde(default, alias = "limitGb")]
    pub limit_gb: Option<f64>,
}

/// Helper facts inside a [`HeartbeatRequest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FactsReport {
    pub os: String,
    pub arch: String,
    pub cpu_cores: i64,
    #[serde(default)]
    pub cpu_model: Option<String>,
    #[serde(default)]
    pub hardware: Option<HardwareReport>,
    pub ram_total_mb: i64,
    pub disk_total_gb: i64,
    pub free_ram_mb: i64,
    pub free_disk_gb: i64,
    #[serde(default)]
    pub gpu: Vec<GpuInfo>,
    pub capabilities: Capabilities,
    #[serde(default)]
    pub problems: Vec<HostProblem>,
    #[serde(default)]
    pub agent_version: Option<String>,
    #[serde(default)]
    pub engine: Option<EngineReport>,
    #[serde(default)]
    pub agent_build: Option<String>,
    #[serde(default)]
    pub sandbox: Option<SandboxFacts>,
}

/// One workload entry inside a [`HeartbeatRequest`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkloadReport {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub state: String,
    pub cpu: i64,
    pub ram_mb: i64,
    pub disk_gb: i64,
    pub gpu_mode: String,
    #[serde(default)]
    pub address: Option<String>,
    #[serde(default)]
    pub bundle_version: Option<String>,
    #[serde(default)]
    pub stopped_reason: Option<StoppedReasonReport>,
    #[serde(default)]
    pub init_mode: Option<String>,
    #[serde(default)]
    pub gpu_memory_gb: Option<i64>,
}

/// Parsed helper heartbeat payload (`HeartbeatRequest` in `Requests.swift`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HeartbeatRequest {
    pub facts: FactsReport,
    pub workloads: Vec<WorkloadReport>,
    #[serde(default)]
    pub bundle_version: Option<String>,
    #[serde(default)]
    pub agent_port: Option<i64>,
}

/// App summary attached to [`WorkloadSummary`] (`WorkloadAppSummary` in `MachineModels.swift`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkloadAppSummary {
    pub name: String,
    pub state: String,
    pub message: Option<String>,
}

impl From<AppRecord> for WorkloadAppSummary {
    fn from(record: AppRecord) -> Self {
        Self {
            name: record.app,
            state: record.phase.as_str().to_owned(),
            message: record.message,
        }
    }
}

/// Operator-facing workload summary (`WorkloadSummary` in `MachineModels.swift`; missing values encode as `null`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkloadSummary {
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
    pub app: Option<WorkloadAppSummary>,
    pub gpu_memory_gb: Option<i64>,
    pub created_by: Option<VmCreatedBy>,
}

/// Operator-facing machine summary (`MachineSummary` in `MachineModels.swift`; missing values encode as `null`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MachineSummary {
    pub id: String,
    pub name: String,
    pub ip: Option<String>,
    pub os: Option<String>,
    pub arch: Option<String>,
    pub cpu_cores: Option<i64>,
    pub cpu_model: Option<String>,
    pub hardware: Option<HardwareReport>,
    pub ram_total_mb: Option<i64>,
    pub disk_total_gb: Option<i64>,
    pub free_ram_mb: Option<i64>,
    pub free_disk_gb: Option<i64>,
    pub gpu: Vec<GpuInfo>,
    pub capabilities: Option<Capabilities>,
    pub settings: Option<MachineSettings>,
    pub problems: Vec<HostProblem>,
    pub agent_version: Option<String>,
    pub agent_build: Option<String>,
    pub engine: Option<EngineReport>,
    pub sandbox: Option<SandboxFacts>,
    pub bundle_version: Option<String>,
    pub state: String,
    pub state_pending: bool,
    pub last_seen: Option<String>,
    pub workloads: Vec<WorkloadSummary>,
    pub gpu_booking: Option<GpuBookingSummary>,
}

/// Connection endpoint used by the Parent to dispatch commands to a machine's helper.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentEndpoint {
    pub ip: String,
    pub port: i64,
    pub sealed_command_token: String,
}

/// Machine state derivation constants and pure functions (`MachineStates` in `MachineState.swift`).
pub struct MachineStates;

impl MachineStates {
    pub const HEARTBEAT_SECONDS: i64 = 15;
    pub const MISSED_BEFORE_OFFLINE: i64 = 3;
    pub const OBSERVATION_SECONDS: i64 = 45;

    /// Derives `"online"`, `"busy"`, or `"offline"`.
    pub fn derive(last_seen: Option<i64>, now: i64, workload_states: &[&str]) -> &'static str {
        let Some(seen) = last_seen else { return "offline" };
        if now - seen > Self::HEARTBEAT_SECONDS * Self::MISSED_BEFORE_OFFLINE {
            return "offline";
        }
        if workload_states.iter().any(|s| matches!(*s, "provisioning" | "deleting")) {
            return "busy";
        }
        "online"
    }

    /// Returns `true` during the 45s post-restart observation window before a machine's first current heartbeat.
    pub fn state_pending(last_seen: Option<i64>, now: i64, observing_since: i64, state: &str) -> bool {
        if state != "offline" || now >= observing_since + Self::OBSERVATION_SECONDS {
            return false;
        }
        match last_seen {
            None => true,
            Some(seen) => seen < observing_since,
        }
    }
}

/// Errors returned by [`MachineStore`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum MachineError {
    #[error("machine already exists")]
    Exists,
    #[error("machine not found")]
    NotFound,
    #[error(transparent)]
    Database(#[from] DatabaseError),
}
