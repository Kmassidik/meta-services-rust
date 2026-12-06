//! The root part of "Install it for me" for full VMs: qemu and the UEFI firmware it boots with, then the
//! KVM module. Everything is fixed text; the only thing read from the computer is its own CPU type.
//!
//! `qemu-system-modules-spice` and `qemu-utils` are not optional: Incus asks for a SPICE display and runs
//! `qemu-img` on an image before it can start a VM from it (seen on the RTX 5090, 2026-10-26).

use super::install_missing_scripts::InstallMissingScripts;

pub struct VmPackagesScript;

const BODY: &str = r##"case "$(uname -m)" in
  x86_64|amd64) packages='qemu-system-x86 qemu-system-modules-spice ovmf qemu-utils' ;;
  aarch64|arm64) packages='qemu-system-arm qemu-system-modules-spice qemu-efi-aarch64 qemu-utils' ;;
  *) fail 'this computer'"'"'s CPU type is not one qemu is installed for here' ;;
esac
aptget install --no-install-recommends $packages || fail 'installing qemu did not work'
command -v qemu-system-x86_64 >/dev/null 2>&1 || command -v qemu-system-aarch64 >/dev/null 2>&1 || fail 'qemu is still missing after the install'
command -v qemu-img >/dev/null 2>&1 || fail 'qemu is installed, but qemu-img is still missing, so Incus cannot read a VM image'
# Both modules are tried: the one for another maker fails with "not found", and that is fine.
for module in kvm_amd kvm_intel; do
  modprobe "$module" >"$log" 2>&1 || true
done
[ -e /dev/kvm ] || fail 'qemu was installed, but /dev/kvm is still missing: the KVM module did not load, so virtualization may be turned off in the BIOS'
echo '@DETAIL@ /dev/kvm is there now, so full VMs can run'
"##;

impl VmPackagesScript {
    pub const X86_PACKAGES: &'static str = "qemu-system-x86 qemu-system-modules-spice ovmf qemu-utils";
    pub const ARM_PACKAGES: &'static str = "qemu-system-arm qemu-system-modules-spice qemu-efi-aarch64 qemu-utils";

    pub fn body() -> String {
        InstallMissingScripts::with_markers(BODY)
    }
}
