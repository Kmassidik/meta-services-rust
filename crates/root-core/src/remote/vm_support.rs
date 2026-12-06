//! The "Can run workloads" row for a Linux computer. "There is no /dev/kvm" has several different causes and only one of them is the BIOS, so each cause gets
//! its own sentence: virtualization off in the BIOS, virtualization on but the KVM module not loaded, or a computer that could not say which. qemu is named on
//! its own, because Incus makes containers without it; it is only needed for full VMs.
//!
//! The row is always a tick on Linux: containers work, so the computer can be added. What is missing is said, and the offer turns it into full VMs.

use super::missing::install_offers::InstallOffers;
use super::missing::manual_fixes::ManualFixes;
use super::missing::missing_part::MissingPart;
use super::remote_facts::RemoteFacts;
use crate::installs::Requirement;

pub struct VmSupport;

impl VmSupport {
    pub const ROW_ID: &'static str = "vm_support";
    pub const LABEL: &'static str = "Can run workloads";

    pub const KVM_THERE: &'static str = "/dev/kvm is there: VMs and containers.";
    /// `/dev/kvm` is there but qemu is not: containers work, full VMs do not, so the row must not claim "VMs and containers".
    pub const KVM_THERE_BUT_NO_QEMU: &'static str = "Containers only: /dev/kvm is there, but qemu is not fully installed.";
    pub const BIOS_OFF: &'static str = "Containers only: virtualization is off in the BIOS.";
    pub const MODULE_NOT_LOADED: &'static str = "Containers only: virtualization is on, but the KVM module is not loaded.";
    pub const NO_KVM: &'static str = "Containers only: there is no /dev/kvm, so full VMs cannot run.";
    pub const UNKNOWN_KVM: &'static str = "Could not check /dev/kvm.";
    pub const NO_QEMU: &'static str = "qemu is not fully installed.";

    pub const AMD_MODULE: &'static str = "kvm_amd";
    pub const INTEL_MODULE: &'static str = "kvm_intel";

    /// Debian and Ubuntu name these by the emulated machine: `qemu-system-x86` and its UEFI firmware `ovmf` on x86, `qemu-system-arm` (it holds
    /// `qemu-system-aarch64`) and `qemu-efi-aarch64` (the arm64 UEFI firmware) on ARM.
    pub const X86_PACKAGES: &'static str = "qemu-system-x86 qemu-system-modules-spice ovmf qemu-utils";
    pub const ARM_PACKAGES: &'static str = "qemu-system-arm qemu-system-modules-spice qemu-efi-aarch64 qemu-utils";

    const BIOS_FIX: &'static str = "Turn virtualization on in that computer's BIOS or UEFI (SVM on an AMD chip, Intel VT on an Intel chip), then check again.";

    /// The row is a tick with something to do exactly when the part it can install is missing: no `/dev/kvm`, or no qemu. A fact the computer did not answer is
    /// never counted as missing, so a machine that could not say is never told it is broken.
    pub fn requirement(facts: &RemoteFacts) -> Requirement {
        if !InstallOffers::needed(MissingPart::VmPackages, facts) {
            return Requirement::new(Self::ROW_ID, Self::LABEL, true, Self::detail(facts), None, None);
        }
        Requirement::still_worth_doing(
            Self::ROW_ID,
            Self::LABEL,
            Self::detail(facts),
            Self::fix(facts),
            InstallOffers::offer(MissingPart::VmPackages, facts),
        )
    }

    pub fn detail(facts: &RemoteFacts) -> String {
        match facts.kvm {
            Some(true) if facts.qemu == Some(false) => Self::KVM_THERE_BUT_NO_QEMU.to_string(),
            Some(true) => Self::KVM_THERE.to_string(),
            Some(false) => Self::with_qemu(Self::reason_without_kvm(facts), facts),
            None => Self::with_qemu(Self::UNKNOWN_KVM, facts),
        }
    }

    fn reason_without_kvm(facts: &RemoteFacts) -> &'static str {
        match facts.virt {
            Some(false) => Self::BIOS_OFF,
            Some(true) => Self::MODULE_NOT_LOADED,
            None => Self::NO_KVM,
        }
    }

    fn with_qemu(text: &str, facts: &RemoteFacts) -> String {
        if facts.qemu == Some(false) {
            return format!("{text} {}", Self::NO_QEMU);
        }
        text.to_string()
    }

    /// What to do by hand. It says the BIOS is off only when the computer said so; a computer that did not say is asked to check.
    pub fn fix(facts: &RemoteFacts) -> String {
        let qemu = if facts.qemu == Some(false) { Some(ManualFixes::qemu(facts)) } else { None };
        [Self::kvm_fix(facts), qemu].into_iter().flatten().collect::<Vec<_>>().join(" ")
    }

    fn kvm_fix(facts: &RemoteFacts) -> Option<String> {
        if facts.kvm == Some(true) {
            return None;
        }
        let load = Self::load_command(facts);
        Some(match facts.virt {
            Some(false) => Self::BIOS_FIX.to_string(),
            Some(true) => format!("Load the KVM module on that computer: {load}. Then check again."),
            None => format!(
                "Check that virtualization is turned on in that computer's BIOS or UEFI (SVM on an AMD chip, Intel VT on an Intel chip), then load the KVM module: {load}. Then check again."
            ),
        })
    }

    /// The module name is only known when the chip says who made it; otherwise both are named, because loading the wrong one fails harmlessly ("not found").
    pub fn load_command(facts: &RemoteFacts) -> String {
        let chip = facts.chip.to_lowercase();
        if chip.contains("amd") {
            return format!("`sudo modprobe {}`", Self::AMD_MODULE);
        }
        if chip.contains("intel") {
            return format!("`sudo modprobe {}`", Self::INTEL_MODULE);
        }
        format!("`sudo modprobe {}` on an AMD chip or `sudo modprobe {}` on an Intel chip", Self::AMD_MODULE, Self::INTEL_MODULE)
    }
}

#[cfg(test)]
#[path = "vm_support_tests.rs"]
mod tests;
