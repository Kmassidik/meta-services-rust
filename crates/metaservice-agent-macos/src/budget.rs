//! Host resource reservation (`SpaceBudget`) for macOS agent.
//!
//! Defaults:
//! - RAM reserve: 25% of total RAM, minimum 4 GB.
//! - Disk reserve: 20% of total disk, minimum 30 GB, plus 20 GB safety margin.
//! - Zero or negative `os_available_disk_gb` is treated as unknown.

use serde::{Deserialize, Serialize};

pub const DEFAULT_RAM_RESERVE_RATIO: f64 = 0.25;
pub const MIN_RAM_RESERVE_GB: f64 = 4.0;
pub const DEFAULT_DISK_RESERVE_RATIO: f64 = 0.20;
pub const MIN_DISK_RESERVE_GB: f64 = 30.0;
pub const DISK_SAFETY_MARGIN_GB: f64 = 20.0;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SpaceBudget {
    pub host_total_ram_gb: f64,
    pub host_total_disk_gb: f64,
    pub os_available_disk_gb: Option<f64>,
    pub allocated_ram_gb: f64,
    pub allocated_disk_gb: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BudgetSummary {
    pub reserved_ram_gb: f64,
    pub reserved_disk_gb: f64,
    pub allocatable_ram_gb: f64,
    pub allocatable_disk_gb: f64,
}

impl SpaceBudget {
    /// Creates a new `SpaceBudget`, normalizing zero or negative `os_available_disk_gb` to `None`.
    pub fn new(
        host_total_ram_gb: f64,
        host_total_disk_gb: f64,
        os_available_disk_gb: f64,
        allocated_ram_gb: f64,
        allocated_disk_gb: f64,
    ) -> Self {
        let normalized_os_disk = normalize_os_available_disk(os_available_disk_gb);
        Self {
            host_total_ram_gb: host_total_ram_gb.max(0.0),
            host_total_disk_gb: host_total_disk_gb.max(0.0),
            os_available_disk_gb: normalized_os_disk,
            allocated_ram_gb: allocated_ram_gb.max(0.0),
            allocated_disk_gb: allocated_disk_gb.max(0.0),
        }
    }

    pub fn summary(&self) -> BudgetSummary {
        let reserved_ram_gb = (self.host_total_ram_gb * DEFAULT_RAM_RESERVE_RATIO)
            .max(MIN_RAM_RESERVE_GB);
        let base_disk_reserve = (self.host_total_disk_gb * DEFAULT_DISK_RESERVE_RATIO)
            .max(MIN_DISK_RESERVE_GB);
        let reserved_disk_gb = base_disk_reserve + DISK_SAFETY_MARGIN_GB;

        let max_ram = (self.host_total_ram_gb - reserved_ram_gb).max(0.0);
        let allocatable_ram_gb = (max_ram - self.allocated_ram_gb).max(0.0);

        let disk_ceiling = match self.os_available_disk_gb {
            Some(os_avail) => {
                let by_total = (self.host_total_disk_gb - reserved_disk_gb).max(0.0);
                let by_os = (os_avail - DISK_SAFETY_MARGIN_GB).max(0.0);
                by_total.min(by_os + self.allocated_disk_gb)
            }
            None => (self.host_total_disk_gb - reserved_disk_gb).max(0.0),
        };
        let allocatable_disk_gb = (disk_ceiling - self.allocated_disk_gb).max(0.0);

        BudgetSummary {
            reserved_ram_gb,
            reserved_disk_gb,
            allocatable_ram_gb,
            allocatable_disk_gb,
        }
    }

    /// Checks whether a workload requesting `ram_gb` and `disk_gb` fits in the remaining budget.
    pub fn check_fit(&self, ram_gb: f64, disk_gb: f64) -> Result<(), String> {
        let summary = self.summary();
        if ram_gb > summary.allocatable_ram_gb {
            return Err(format!(
                "insufficient RAM budget: requested {:.1} GB, available {:.1} GB",
                ram_gb, summary.allocatable_ram_gb
            ));
        }
        if disk_gb > summary.allocatable_disk_gb {
            return Err(format!(
                "insufficient disk budget: requested {:.1} GB, available {:.1} GB",
                disk_gb, summary.allocatable_disk_gb
            ));
        }
        Ok(())
    }
}

/// Treats zero, negative, or non-finite `os_available_disk_gb` as unknown (`None`).
pub fn normalize_os_available_disk(value: f64) -> Option<f64> {
    if !value.is_finite() || value <= 0.0 {
        return None;
    }
    Some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_respects_ram_and_disk_minimums() {
        let b = SpaceBudget::new(16.0, 100.0, 0.0, 0.0, 0.0);
        let s = b.summary();
        assert_eq!(s.reserved_ram_gb, 4.0);
        assert_eq!(s.allocatable_ram_gb, 12.0);
        // 20% of 100 = 20 -> min 30 + 20 margin = 50
        assert_eq!(s.reserved_disk_gb, 50.0);
        assert_eq!(s.allocatable_disk_gb, 50.0);
        assert!(b.os_available_disk_gb.is_none());
    }

    #[test]
    fn budget_treats_negative_os_disk_as_unknown() {
        let b = SpaceBudget::new(64.0, 500.0, -12.5, 8.0, 40.0);
        assert!(b.os_available_disk_gb.is_none());
        let s = b.summary();
        assert_eq!(s.reserved_ram_gb, 16.0);
        assert_eq!(s.allocatable_ram_gb, 40.0);
        // 20% of 500 = 100 + 20 margin = 120 -> ceiling 380 - 40 = 340
        assert_eq!(s.allocatable_disk_gb, 340.0);
    }

    #[test]
    fn budget_caps_by_os_available_disk_when_known() {
        let b = SpaceBudget::new(64.0, 1000.0, 45.0, 0.0, 0.0);
        let s = b.summary();
        // OS reports 45 GB free -> minus 20 GB margin = 25 GB allocatable
        assert_eq!(s.allocatable_disk_gb, 25.0);
        assert!(b.check_fit(8.0, 20.0).is_ok());
        assert!(b.check_fit(8.0, 30.0).is_err());
    }
}
