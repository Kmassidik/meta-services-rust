//! Deterministic workload placement across online machines (`Placement`).

use crate::cpu_settings::CpuSettings;
use crate::gpu_limit::{GpuBooking, GpuBookingRefusal, GpuRoom};
use crate::machines::requests::Capabilities;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Snapshot of a candidate machine's free room, capabilities, and limits at placement time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlacementMachine {
    pub id: String,
    pub online: bool,
    pub capabilities: Option<Capabilities>,
    pub free_ram_mb: i64,
    pub free_disk_gb: i64,
    pub has_problems: bool,
    pub at_max_vms: bool,
    pub gpu_room: GpuRoom,
}

impl PlacementMachine {
    pub fn new(
        id: impl Into<String>,
        online: bool,
        capabilities: Option<Capabilities>,
        free_ram_mb: i64,
        free_disk_gb: i64,
    ) -> Self {
        Self {
            id: id.into(),
            online,
            capabilities,
            free_ram_mb,
            free_disk_gb,
            has_problems: false,
            at_max_vms: false,
            gpu_room: GpuRoom::new(false, None, 0),
        }
    }
}

/// Structured refusal explaining why no machine could host a workload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("{message}")]
pub struct PlacementRefusal {
    pub code: String,
    pub message: String,
    pub resource: String,
    pub needed: i64,
    pub free: i64,
}

impl PlacementRefusal {
    pub fn new(
        code: impl Into<String>,
        message: impl Into<String>,
        resource: impl Into<String>,
        needed: i64,
        free: i64,
    ) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            resource: resource.into(),
            needed,
            free,
        }
    }
}

/// Error returned by `Placement::choose`: either a general placement refusal or a GPU booking refusal.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PlacementError {
    #[error("{0}")]
    Placement(PlacementRefusal),
    #[error("{0}")]
    GpuBooking(GpuBookingRefusal),
}

impl PlacementError {
    pub fn code(&self) -> &str {
        match self {
            Self::Placement(r) => &r.code,
            Self::GpuBooking(r) => &r.code,
        }
    }

    pub fn message(&self) -> &str {
        match self {
            Self::Placement(r) => &r.message,
            Self::GpuBooking(r) => &r.message,
        }
    }

    pub fn as_placement(&self) -> Option<&PlacementRefusal> {
        match self {
            Self::Placement(r) => Some(r),
            Self::GpuBooking(_) => None,
        }
    }

    pub fn as_gpu_booking(&self) -> Option<&GpuBookingRefusal> {
        match self {
            Self::GpuBooking(r) => Some(r),
            Self::Placement(_) => None,
        }
    }
}

/// Desired shape, capabilities, and optional target machine for a new workload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlacementWish {
    pub kind: String,
    pub gpu_mode: String,
    pub ram_mb: i64,
    pub disk_gb: i64,
    pub only_machine: Option<String>,
    pub gpu_memory_gb: Option<i64>,
    pub cpu_sockets: Option<i64>,
    pub cpu_type: Option<String>,
    pub cpu_flags: Option<HashMap<String, String>>,
    pub cpu_limit_percent: Option<i64>,
}

impl PlacementWish {
    pub fn new(
        kind: impl Into<String>,
        gpu_mode: impl Into<String>,
        ram_mb: i64,
        disk_gb: i64,
        only_machine: Option<String>,
    ) -> Self {
        Self {
            kind: kind.into(),
            gpu_mode: gpu_mode.into(),
            ram_mb,
            disk_gb,
            only_machine,
            gpu_memory_gb: None,
            cpu_sockets: None,
            cpu_type: None,
            cpu_flags: None,
            cpu_limit_percent: None,
        }
    }
}

/// Pure placement selector: chooses the machine with the most room left after placing.
pub struct Placement;

impl Placement {
    pub const NO_GPU_CONTAINER_MESSAGE: &'static str = "No machine can share its GPU with a container: a machine needs an NVIDIA GPU and the NVIDIA container toolkit installed.";
    pub const NO_GPU_VM_MESSAGE: &'static str = "A VM cannot use the GPU yet: that needs virtualization turned on in the BIOS (SVM) and the card passed through to one VM.";

    pub fn choose(
        machines: &[PlacementMachine],
        wish: &PlacementWish,
    ) -> Result<String, PlacementError> {
        let pool: Vec<&PlacementMachine> = machines
            .iter()
            .filter(|m| wish.only_machine.as_deref().map_or(true, |id| m.id == id))
            .collect();
        if pool.is_empty() {
            return Err(refusal_err("machine_not_found", "no such machine", "capability", 1, 0));
        }
        let online: Vec<&PlacementMachine> = pool.into_iter().filter(|m| m.online).collect();
        if online.is_empty() {
            return Err(refusal_err(
                "no_machine_online",
                "no machine is online to take it",
                "capability",
                1,
                0,
            ));
        }
        let ready: Vec<&PlacementMachine> = online.into_iter().filter(|m| !m.has_problems).collect();
        if ready.is_empty() {
            return Err(refusal_err(
                "machine_needs_setup",
                "the machine reports a problem that stops it from running workloads; see the machine in the panel",
                "capability",
                1,
                0,
            ));
        }
        let open: Vec<&PlacementMachine> = ready.into_iter().filter(|m| !m.at_max_vms).collect();
        if open.is_empty() {
            return Err(refusal_err(
                "machine_at_max_vms",
                "every ready machine already runs the most VMs it was allowed",
                "capability",
                1,
                0,
            ));
        }
        let capable: Vec<&PlacementMachine> = open.into_iter().filter(|m| can_run(m, wish)).collect();
        if capable.is_empty() {
            return Err(refusal_err(
                "missing_capability",
                &no_capable_machine_message(wish),
                "capability",
                1,
                0,
            ));
        }
        let offering = offering_cpu_settings(&capable, wish)?;
        let bookable = with_room_on_card(&offering, wish)?;
        let fitting: Vec<&PlacementMachine> = bookable
            .into_iter()
            .filter(|m| m.free_ram_mb >= wish.ram_mb && m.free_disk_gb >= wish.disk_gb)
            .collect();
        let Some(best) = fitting.into_iter().min_by(|a, b| compare_preference(a, b, wish)) else {
            return Err(PlacementError::Placement(shortage(&offering, wish)));
        };
        Ok(best.id.clone())
    }
}

fn no_capable_machine_message(wish: &PlacementWish) -> String {
    match (wish.gpu_mode.as_str(), wish.kind.as_str()) {
        ("container", "container") => Placement::NO_GPU_CONTAINER_MESSAGE.to_string(),
        ("none", _) => format!("no machine can run a {}", wish.kind),
        _ => Placement::NO_GPU_VM_MESSAGE.to_string(),
    }
}

fn can_run(machine: &PlacementMachine, wish: &PlacementWish) -> bool {
    let Some(caps) = machine.capabilities.as_ref() else {
        return false;
    };
    let kind_ok = if wish.kind == "vm" { caps.vm } else { caps.container };
    if !kind_ok {
        return false;
    }
    match wish.gpu_mode.as_str() {
        "container" => caps.gpu_in_container && wish.kind == "container",
        "passthrough" => caps.gpu_in_vm && wish.kind == "vm",
        _ => true,
    }
}

fn offering_cpu_settings<'a>(
    capable: &[&'a PlacementMachine],
    wish: &PlacementWish,
) -> Result<Vec<&'a PlacementMachine>, PlacementError> {
    let mut ordered = capable.to_vec();
    ordered.sort_by(|a, b| a.id.cmp(&b.id));
    let offering: Vec<&PlacementMachine> = ordered
        .iter()
        .copied()
        .filter(|m| CpuSettings::refusal(m.capabilities.as_ref(), wish).is_none())
        .collect();
    if !offering.is_empty() {
        return Ok(offering);
    }
    let first_refusal = ordered
        .iter()
        .find_map(|m| CpuSettings::refusal(m.capabilities.as_ref(), wish))
        .unwrap_or_else(|| {
            PlacementRefusal::new("missing_capability", no_capable_machine_message(wish), "capability", 1, 0)
        });
    Err(PlacementError::Placement(first_refusal))
}

fn with_room_on_card<'a>(
    capable: &[&'a PlacementMachine],
    wish: &PlacementWish,
) -> Result<Vec<&'a PlacementMachine>, PlacementError> {
    let Some(requested) = wish.gpu_memory_gb else {
        return Ok(capable.to_vec());
    };
    let mut ordered = capable.to_vec();
    ordered.sort_by(|a, b| a.id.cmp(&b.id));
    let fitting: Vec<&PlacementMachine> = ordered
        .iter()
        .copied()
        .filter(|m| GpuBooking::refusal(&m.gpu_room, requested).is_none())
        .collect();
    if !fitting.is_empty() {
        return Ok(fitting);
    }
    if let Some(gpu_err) = ordered.iter().find_map(|m| GpuBooking::refusal(&m.gpu_room, requested)) {
        return Err(PlacementError::GpuBooking(gpu_err));
    }
    Err(refusal_err(
        "missing_capability",
        Placement::NO_GPU_CONTAINER_MESSAGE,
        "capability",
        1,
        0,
    ))
}

/// Orders better candidates first (`Ordering::Less` means `one` beats `other`).
fn compare_preference(
    one: &PlacementMachine,
    other: &PlacementMachine,
    wish: &PlacementWish,
) -> std::cmp::Ordering {
    let left = (one.free_ram_mb - wish.ram_mb, one.free_disk_gb - wish.disk_gb);
    let right = (other.free_ram_mb - wish.ram_mb, other.free_disk_gb - wish.disk_gb);
    right.cmp(&left).then_with(|| one.id.cmp(&other.id))
}

fn shortage(capable: &[&PlacementMachine], wish: &PlacementWish) -> PlacementRefusal {
    let roomiest = capable
        .iter()
        .copied()
        .max_by(|a, b| {
            (a.free_ram_mb, a.free_disk_gb)
                .cmp(&(b.free_ram_mb, b.free_disk_gb))
                .then_with(|| b.id.cmp(&a.id))
        })
        .expect("capable pool is non-empty");
    if roomiest.free_ram_mb < wish.ram_mb {
        return PlacementRefusal::new(
            "not_enough_room",
            "not enough RAM",
            "ram_mb",
            wish.ram_mb,
            roomiest.free_ram_mb,
        );
    }
    PlacementRefusal::new(
        "not_enough_room",
        "not enough disk",
        "disk_gb",
        wish.disk_gb,
        roomiest.free_disk_gb,
    )
}

fn refusal_err(
    code: &str,
    message: &str,
    resource: &str,
    needed: i64,
    free: i64,
) -> PlacementError {
    PlacementError::Placement(PlacementRefusal::new(code, message, resource, needed, free))
}

#[cfg(test)]
#[path = "placement_tests.rs"]
mod tests;
