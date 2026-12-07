//! Pre-install computer requirements (`ComputerChecks`, `Requirement`, `InstallOffer`).

use serde::{Deserialize, Serialize};

/// Automated fix offer attached to a failed (or upgradable) pre-install requirement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallOffer {
    pub part: String,
    #[serde(alias = "needsPassword")]
    pub needs_password: bool,
}

impl InstallOffer {
    pub fn new(part: impl Into<String>, needs_password: bool) -> Self {
        Self {
            part: part.into(),
            needs_password,
        }
    }
}

/// One pre-install check row shown when adding a machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Requirement {
    pub id: String,
    pub label: String,
    pub ok: bool,
    pub detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub install: Option<InstallOffer>,
}

impl Requirement {
    pub fn new(
        id: impl Into<String>,
        label: impl Into<String>,
        ok: bool,
        detail: impl Into<String>,
        fix: Option<String>,
        install: Option<InstallOffer>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            ok,
            detail: detail.into(),
            fix: if ok { None } else { fix },
            install: if ok { None } else { install },
        }
    }

    /// A passing check (`ok: true`) that still offers an optional upgrade (e.g. full VMs on top of containers).
    pub fn still_worth_doing(
        id: impl Into<String>,
        label: impl Into<String>,
        detail: impl Into<String>,
        fix: impl Into<String>,
        install: Option<InstallOffer>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            ok: true,
            detail: detail.into(),
            fix: Some(fix.into()),
            install,
        }
    }
}

/// Minimum host thresholds checked before installing a MetaService helper.
pub struct ComputerChecks;

impl ComputerChecks {
    pub const MINIMUM_FREE_DISK_GB: i64 = 20;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requirement_clears_fix_and_offer_when_ok_unless_still_worth_doing() {
        let passed = Requirement::new(
            "disk",
            "Free disk",
            true,
            "100 GB free",
            Some("free space".into()),
            Some(InstallOffer::new("vm_tool", true)),
        );
        assert!(passed.ok);
        assert_eq!(passed.fix, None);
        assert_eq!(passed.install, None);

        let failed = Requirement::new(
            "python",
            "Python 3",
            false,
            "missing",
            Some("apt install python3".into()),
            Some(InstallOffer::new("python", true)),
        );
        assert!(!failed.ok);
        assert!(failed.fix.is_some());
        assert!(failed.install.is_some());

        let optional_upgrade = Requirement::still_worth_doing(
            "workloads",
            "Can run workloads",
            "Containers work",
            "Install QEMU for VMs",
            Some(InstallOffer::new("vm_packages", true)),
        );
        assert!(optional_upgrade.ok);
        assert_eq!(optional_upgrade.fix.as_deref(), Some("Install QEMU for VMs"));
        assert!(optional_upgrade.install.is_some());
        assert_eq!(ComputerChecks::MINIMUM_FREE_DISK_GB, 20);
    }
}
