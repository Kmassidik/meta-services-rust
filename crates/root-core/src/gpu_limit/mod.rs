//! GPU VRAM booking calculations and capacity refusals (`GpuLimit/GpuBooking.swift`).

use crate::machines::GpuInfo;
use serde::{Deserialize, Serialize};
use std::ops::RangeInclusive;

/// GPU booking inputs for a machine when evaluating a requested VRAM cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GpuRoom {
    pub announces_limit: bool,
    pub total_gb: Option<i64>,
    pub booked_gb: i64,
}

impl GpuRoom {
    pub fn new(announces_limit: bool, total_gb: Option<i64>, booked_gb: i64) -> Self {
        Self {
            announces_limit,
            total_gb,
            booked_gb,
        }
    }
}

/// Summary of total, booked, and free GPU VRAM in GB shown in the panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuBookingSummary {
    #[serde(alias = "totalGb")]
    pub total_gb: i64,
    #[serde(alias = "bookedGb")]
    pub booked_gb: i64,
    #[serde(alias = "freeGb")]
    pub free_gb: i64,
}

/// Structured 409 refusal when a GPU VRAM booking cannot be satisfied.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("{message}")]
pub struct GpuBookingRefusal {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none", alias = "freeGb")]
    pub free_gb: Option<i64>,
}

/// Pure GPU VRAM booking rules.
pub struct GpuBooking;

impl GpuBooking {
    pub const MEGABYTES_PER_GB: i64 = 1024;
    pub const ALLOWED_GB: RangeInclusive<i64> = 1..=1024;

    pub const HELPER_TOO_OLD_CODE: &'static str = "helper_too_old";
    pub const HELPER_TOO_OLD_MESSAGE: &'static str = "Update the helper on this machine first.";
    pub const UNKNOWN_MEMORY_CODE: &'static str = "gpu_memory_unknown";
    pub const UNKNOWN_MEMORY_MESSAGE: &'static str =
        "This machine does not say how much memory its card has, so a limit cannot be booked.";
    pub const NOT_AVAILABLE_CODE: &'static str = "gpu_memory_not_available";

    pub fn total_gb(gpu: &[GpuInfo]) -> Option<i64> {
        let memory_mb = gpu.first().and_then(|g| g.memory_mb)?;
        if memory_mb <= 0 {
            return None;
        }
        Some(memory_mb / Self::MEGABYTES_PER_GB)
    }

    pub fn summary(total: Option<i64>, booked: i64) -> Option<GpuBookingSummary> {
        let total_gb = total?;
        Some(GpuBookingSummary {
            total_gb,
            booked_gb: booked,
            free_gb: (total_gb - booked).max(0),
        })
    }

    pub fn refusal(room: &GpuRoom, requested_gb: i64) -> Option<GpuBookingRefusal> {
        if !room.announces_limit {
            return Some(GpuBookingRefusal {
                code: Self::HELPER_TOO_OLD_CODE.to_string(),
                message: Self::HELPER_TOO_OLD_MESSAGE.to_string(),
                free_gb: None,
            });
        }
        let Some(total) = room.total_gb else {
            return Some(GpuBookingRefusal {
                code: Self::UNKNOWN_MEMORY_CODE.to_string(),
                message: Self::UNKNOWN_MEMORY_MESSAGE.to_string(),
                free_gb: None,
            });
        };
        let free = (total - room.booked_gb).max(0);
        if requested_gb <= free {
            return None;
        }
        Some(GpuBookingRefusal {
            code: Self::NOT_AVAILABLE_CODE.to_string(),
            message: format!("Only {free} GB of the card's {total} GB is still free to book."),
            free_gb: Some(free),
        })
    }
}

#[cfg(test)]
#[path = "gpu_limit_tests.rs"]
mod tests;
