//! The "To fix" line for a part that is missing, for a person who installs it by hand. Every package
//! command here is the one the system's own documentation gives.

use super::autostart_script::AutostartScript;
use super::missing_part::PackageManager;
use super::vm_packages_script::VmPackagesScript;
use crate::remote::remote_facts::RemoteFacts;

pub struct ManualFixes;

const ARM_CHIPS: [&str; 2] = ["arm64", "aarch64"];

impl ManualFixes {
    pub const INCUS_DOCS: &'static str = "https://linuxcontainers.org/incus/docs/main/installing/";
    pub const ZABBLY: &'static str = "https://github.com/zabbly/incus";
    pub const TOOLKIT_DOCS: &'static str = "https://docs.nvidia.com/datacenter/cloud-native/container-toolkit/latest/install-guide.html";
    const AFTER_INCUS: &'static str = "Then add the login user to the `incus-admin` group, run `sudo incus admin init --minimal`, and check again.";

    pub fn vm_tool(facts: &RemoteFacts) -> String {
        if facts.is_mac() {
            return "Press Install it for me and type the Mac's password once, or download Apple's container installer from https://github.com/apple/container/releases and open it on that Mac. Then check again.".to_string();
        }
        let after = Self::AFTER_INCUS;
        match facts.package_manager {
            Some(PackageManager::Apt) => format!("Run `sudo apt install incus`. That works on Debian 13 and Ubuntu 24.04 or newer; an older one needs {}. {after}", Self::ZABBLY),
            Some(PackageManager::Dnf) => format!("Run `sudo dnf install incus`. {after}"),
            Some(PackageManager::Pacman) => format!("Run `sudo pacman -S incus`. {after}"),
            Some(PackageManager::Zypper) => format!("Run `sudo zypper in incus`. {after}"),
            Some(PackageManager::Apk) => format!("Follow the Alpine steps at {} (the edge repositories, `apk add incus incus-client`, `rc-update add incusd`, `rc-service incusd start`). {after}", Self::INCUS_DOCS),
            None => format!("Follow {} for this system. {after}", Self::INCUS_DOCS),
        }
    }

    /// NVIDIA's own steps (its install guide): add NVIDIA's package source and signing key, then install the package.
    pub fn gpu_toolkit(facts: &RemoteFacts) -> String {
        let docs = Self::TOOLKIT_DOCS;
        if facts.package_manager != Some(PackageManager::Apt) {
            return format!("Follow NVIDIA's install guide for this system: {docs}. Then check again.");
        }
        format!("Follow NVIDIA's install guide ({docs}): add NVIDIA's package source and signing key, run `sudo apt-get update`, then `sudo apt-get install -y nvidia-container-toolkit`. Then check again.")
    }

    pub fn python(facts: &RemoteFacts) -> String {
        if facts.is_mac() {
            return "Install it with `xcode-select --install`, then check again.".to_string();
        }
        match facts.package_manager {
            Some(PackageManager::Dnf) => "Install it with `sudo dnf install python3`, then check again.",
            Some(PackageManager::Pacman) => "Install it with `sudo pacman -S python`, then check again.",
            Some(PackageManager::Zypper) => "Install it with `sudo zypper in python3`, then check again.",
            Some(PackageManager::Apk) => "Install it with `apk add python3` (as root), then check again.",
            Some(PackageManager::Apt) | None => "Install it with `sudo apt install python3`, then check again.",
        }
        .to_string()
    }

    /// qemu is what runs a full VM; Incus makes containers without it.
    pub fn qemu(facts: &RemoteFacts) -> String {
        let arm = ARM_CHIPS.contains(&facts.arch.as_str());
        let packages = if arm { VmPackagesScript::ARM_PACKAGES } else { VmPackagesScript::X86_PACKAGES };
        match facts.package_manager {
            Some(PackageManager::Apt) | None => format!("Install qemu with `sudo apt install {packages}`, then check again."),
            Some(_) => "Install qemu and its UEFI firmware from this system's packages, then check again.".to_string(),
        }
    }

    /// "Starts at boot" is one file the system's own boot service reads: a LaunchAgent on a Mac, a unit file on Linux.
    pub fn autostart(facts: &RemoteFacts) -> String {
        let service = if facts.is_mac() {
            format!("~/{}/{}.plist", AutostartScript::AGENT_FOLDER, AutostartScript::LABEL)
        } else {
            AutostartScript::LINUX_PATH.to_string()
        };
        format!("Run `sh {}/start.sh` after each restart, or have an admin add the boot service file {service}, as the install does.", facts.box_path())
    }
}
