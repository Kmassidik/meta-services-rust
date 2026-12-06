use super::*;
use crate::remote::remote_facts::RemoteProbe;
use crate::remote::remote_verify::RemoteVerify;
use std::collections::BTreeSet;

const BASE: &str = "os=Linux\narch=x86_64\nuser=build\nram_mb=32000\ndisk_free_gb=400\nport_9101=free\n";
const AMD_CHIP: &str = "chip=AMD Ryzen 9 9950X 16-Core Processor\n";
const INTEL_CHIP: &str = "chip=Intel(R) Core(TM) i9-14900K\n";

fn builds(list: &[&str]) -> BTreeSet<String> {
    list.iter().map(|b| b.to_string()).collect()
}

fn row_of(text: &str, build: &str) -> Requirement {
    let facts = RemoteProbe::parse(text).unwrap();
    RemoteVerify::run(&facts, "SHA256:a", &builds(&[build]), "http://x:9102").requirements.into_iter().find(|r| r.id == "vm_support").unwrap()
}

fn requirement(text: &str) -> Requirement {
    row_of(&format!("{BASE}{text}"), "linux-x86_64")
}

#[test]
fn with_kvm_and_qemu_the_row_is_a_plain_tick() {
    let row = requirement("kvm=yes\nvirt=yes\nqemu=yes\n");
    assert!(row.ok);
    assert_eq!(row.label, "Can run workloads");
    assert_eq!(row.detail, "/dev/kvm is there: VMs and containers.");
    assert_eq!(row.fix, None, "nothing to do");
    assert_eq!(row.install, None);
}

#[test]
fn without_kvm_and_virtualization_off_the_bios_is_named() {
    let row = requirement("kvm=no\nvirt=no\nqemu=yes\n");
    assert!(row.ok, "containers still work, so the computer can be added");
    assert_eq!(row.detail, "Containers only: virtualization is off in the BIOS.");
    let fix = row.fix.unwrap();
    assert!(fix.contains("SVM"), "the fix names AMD's setting: {fix}");
    assert!(fix.contains("Intel VT"), "and Intel's: {fix}");
}

#[test]
fn without_kvm_but_virtualization_on_the_module_is_named_never_the_bios() {
    let amd = requirement(&format!("kvm=no\nvirt=yes\nqemu=yes\n{AMD_CHIP}"));
    assert_eq!(amd.detail, "Containers only: virtualization is on, but the KVM module is not loaded.");
    let amd_fix = amd.fix.clone().unwrap();
    assert!(amd_fix.contains("sudo modprobe kvm_amd"), "{amd_fix}");
    assert!(!amd.detail.contains("BIOS"), "the BIOS is already right, so it must not be blamed");
    assert!(!amd_fix.contains("BIOS"), "{amd_fix}");
    let intel = requirement(&format!("kvm=no\nvirt=yes\nqemu=yes\n{INTEL_CHIP}"));
    let intel_fix = intel.fix.unwrap();
    assert!(intel_fix.contains("sudo modprobe kvm_intel"), "{intel_fix}");
}

#[test]
fn an_unknown_chip_is_told_both_module_names() {
    let fix = requirement("kvm=no\nvirt=yes\nqemu=yes\n").fix.unwrap();
    assert!(fix.contains("kvm_amd") && fix.contains("kvm_intel"), "{fix}");
}

#[test]
fn a_machine_that_could_not_say_whether_virtualization_is_on_is_never_told_it_is_off() {
    let row = requirement("kvm=no\nqemu=yes\n");
    assert_eq!(row.detail, VmSupport::NO_KVM);
    assert!(!row.detail.contains("BIOS"));
    let fix = row.fix.unwrap();
    assert!(fix.contains("Check that virtualization is turned on"), "{fix}");
}

#[test]
fn missing_qemu_is_added_to_the_sentence_and_can_come_with_a_missing_kvm() {
    let qemu_only = requirement("kvm=yes\nvirt=yes\nqemu=no\n");
    // It must not claim "VMs and containers" while qemu is missing: the badge takes the first words of this sentence.
    assert_eq!(qemu_only.detail, VmSupport::KVM_THERE_BUT_NO_QEMU);
    assert!(!qemu_only.detail.contains("VMs and containers"));
    let qemu_fix = qemu_only.fix.unwrap();
    for package in ["qemu-system-x86", "qemu-utils", "qemu-system-modules-spice", "ovmf"] {
        assert!(qemu_fix.contains(package), "{package} in {qemu_fix}");
    }
    let both = requirement(&format!("kvm=no\nvirt=yes\nqemu=no\n{AMD_CHIP}"));
    assert_eq!(both.detail, "Containers only: virtualization is on, but the KVM module is not loaded. qemu is not fully installed.");
    let both_fix = both.fix.unwrap();
    assert!(both_fix.contains("kvm_amd") && both_fix.contains("qemu-system-x86"), "{both_fix}");
}

#[test]
fn an_arm_computer_gets_the_arm_package_names() {
    let row = row_of("os=Linux\narch=aarch64\nuser=u\nkvm=no\nvirt=unknown\nqemu=no\ndisk_free_gb=400\nram_mb=32000\nport_9101=free\n", "linux-arm64");
    let fix = row.fix.unwrap();
    for package in ["qemu-system-arm", "qemu-efi-aarch64", "qemu-utils", "qemu-system-modules-spice"] {
        assert!(fix.contains(package), "{package} in {fix}");
    }
}

#[test]
fn the_mac_row_is_unchanged() {
    let apple = row_of("os=Darwin\narch=arm64\nuser=mac\nport_9101=free\n", "darwin-arm64");
    assert_eq!([apple.label.as_str(), apple.detail.as_str()], ["Can run VMs", "Apple Silicon can."]);
    assert_eq!(apple.fix, None);
}
