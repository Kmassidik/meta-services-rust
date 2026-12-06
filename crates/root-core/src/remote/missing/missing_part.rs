//! What the check can install for the person: the parts that a cross can be about, and the offers made for them.

use super::apple_container_script::AppleContainerScript;
use crate::installs::InstallOffer;
use crate::remote::remote_facts::{RemoteFacts, SudoAccess};
use crate::remote::remote_install_options::RemoteInstallOptions;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MissingPart {
    VmTool,
    Python,
    /// NVIDIA's container toolkit. Only offered where an NVIDIA card was found.
    GpuToolkit,
    /// qemu and the KVM module. Not needed for containers.
    VmPackages,
    /// The registration that makes this computer's helper start again by itself at boot.
    Autostart,
    /// Turns the firewall on. Offered under the security row, not under a cross.
    Firewall,
    /// Turns SSH password login off. Offered only when the login user has a key.
    PasswordLogin,
}

impl MissingPart {
    pub const ALL: [MissingPart; 7] = [
        MissingPart::VmTool,
        MissingPart::Python,
        MissingPart::GpuToolkit,
        MissingPart::VmPackages,
        MissingPart::Autostart,
        MissingPart::Firewall,
        MissingPart::PasswordLogin,
    ];

    pub fn raw_value(&self) -> &'static str {
        match self {
            MissingPart::VmTool => "vm_tool",
            MissingPart::Python => "python",
            MissingPart::GpuToolkit => "gpu_toolkit",
            MissingPart::VmPackages => "vm_packages",
            MissingPart::Autostart => "autostart",
            MissingPart::Firewall => "firewall",
            MissingPart::PasswordLogin => "password_login",
        }
    }

    pub fn from_raw(raw: &str) -> Option<MissingPart> {
        Self::ALL.iter().copied().find(|part| part.raw_value() == raw)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PackageManager {
    Apt,
    Dnf,
    Pacman,
    Zypper,
    Apk,
}

impl PackageManager {
    pub fn raw_value(&self) -> &'static str {
        match self {
            PackageManager::Apt => "apt",
            PackageManager::Dnf => "dnf",
            PackageManager::Pacman => "pacman",
            PackageManager::Zypper => "zypper",
            PackageManager::Apk => "apk",
        }
    }

    pub fn from_raw(raw: &str) -> Option<PackageManager> {
        [Self::Apt, Self::Dnf, Self::Pacman, Self::Zypper, Self::Apk]
            .into_iter()
            .find(|manager| manager.raw_value() == raw)
    }
}

pub struct InstallOffers;

impl InstallOffers {
    /// "Install it for me" for a part, or None when nothing is offered. "Starts at boot" is not a package: it
    /// is one file the system's own boot service reads, so a Mac with sudo is allowed as well as apt Linux.
    pub fn offer(part: MissingPart, facts: &RemoteFacts) -> Option<InstallOffer> {
        let needs_password = facts.sudo == SudoAccess::Password;
        if part == MissingPart::Firewall || part == MissingPart::PasswordLogin {
            return (facts.sudo != SudoAccess::None).then(|| InstallOffer::new(part.raw_value(), needs_password));
        }
        if !Self::needed(part, facts) || !Self::can_install(part, facts) {
            return None;
        }
        Some(InstallOffer::new(part.raw_value(), needs_password))
    }

    /// Writing a file outside the home folder is the only privileged step, so a login with no sudo cannot do it.
    fn can_install(part: MissingPart, facts: &RemoteFacts) -> bool {
        if facts.sudo == SudoAccess::None {
            return false;
        }
        if part == MissingPart::Autostart && facts.is_mac() {
            return true;
        }
        if part == MissingPart::VmTool && facts.is_mac() {
            return AppleContainerScript::supports(facts);
        }
        if part == MissingPart::PasswordLogin {
            return true;
        }
        facts.is_linux() && facts.package_manager == Some(PackageManager::Apt)
    }

    /// True when that part really is missing on this computer: nothing is offered for a part that is already there.
    pub fn needed(part: MissingPart, facts: &RemoteFacts) -> bool {
        match part {
            MissingPart::VmTool => !facts.has_tool(if facts.is_mac() { "container" } else { "incus" }),
            MissingPart::Python => !facts.has_tool("python3"),
            MissingPart::GpuToolkit => facts.nvidia_gpu.is_some() && !facts.has_gpu_toolkit(),
            MissingPart::VmPackages => facts.kvm == Some(false) || facts.qemu == Some(false),
            // The check only answers this on a computer whose box it found, and the box has to be a path this
            // parent can write a file for.
            MissingPart::Autostart => facts.autostart == Some(false) && RemoteInstallOptions::is_plain_path(&facts.box_path()),
            MissingPart::Firewall | MissingPart::PasswordLogin => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_values_round_trip() {
        for part in MissingPart::ALL {
            assert_eq!(MissingPart::from_raw(part.raw_value()), Some(part));
        }
        assert_eq!(MissingPart::from_raw("rm -rf"), None);
        assert_eq!(MissingPart::from_raw("password_login"), Some(MissingPart::PasswordLogin));
    }

    fn linux(sudo: SudoAccess) -> RemoteFacts {
        let mut facts = RemoteFacts::new();
        facts.os = "Linux".into();
        facts.arch = "aarch64".into();
        facts.package_manager = Some(PackageManager::Apt);
        facts.sudo = sudo;
        facts
    }

    #[test]
    fn apt_with_sudo_offers_the_install_and_says_whether_a_password_is_needed() {
        let with_password = linux(SudoAccess::Password);
        assert_eq!(InstallOffers::offer(MissingPart::VmTool, &with_password), Some(InstallOffer::new("vm_tool", true)));
        assert_eq!(InstallOffers::offer(MissingPart::Python, &with_password), Some(InstallOffer::new("python", true)));
        let passwordless = InstallOffers::offer(MissingPart::VmTool, &linux(SudoAccess::Passwordless));
        assert_eq!(passwordless.map(|offer| offer.needs_password), Some(false));
    }

    #[test]
    fn no_offer_where_the_install_is_not_built_or_not_possible() {
        assert_eq!(InstallOffers::offer(MissingPart::VmTool, &linux(SudoAccess::None)), None, "no sudo");
        let mut dnf = linux(SudoAccess::Password);
        dnf.package_manager = Some(PackageManager::Dnf);
        assert_eq!(InstallOffers::offer(MissingPart::VmTool, &dnf), None, "dnf is not built");
        dnf.package_manager = None;
        assert_eq!(InstallOffers::offer(MissingPart::VmTool, &dnf), None, "unknown package manager");
        let mut done = linux(SudoAccess::Password);
        done.tools.insert("incus".into());
        done.tools.insert("python3".into());
        assert_eq!(InstallOffers::offer(MissingPart::VmTool, &done), None, "a passing row has no offer");
    }

    #[test]
    fn a_mac_gets_apples_container_tool_but_not_python() {
        let mut mac = RemoteFacts::new();
        mac.os = "Darwin".into();
        mac.arch = "arm64".into();
        mac.sudo = SudoAccess::Password;
        assert!(InstallOffers::offer(MissingPart::VmTool, &mac).is_some());
        assert_eq!(InstallOffers::offer(MissingPart::Python, &mac), None);
        assert_eq!(InstallOffers::offer(MissingPart::VmPackages, &mac), None, "a Mac is never asked");
    }

    #[test]
    fn vm_packages_are_offered_only_when_kvm_or_qemu_is_missing() {
        let mut facts = linux(SudoAccess::Password);
        facts.kvm = Some(false);
        assert_eq!(InstallOffers::offer(MissingPart::VmPackages, &facts), Some(InstallOffer::new("vm_packages", true)));
        facts.kvm = Some(true);
        assert_eq!(InstallOffers::offer(MissingPart::VmPackages, &facts), None, "nothing is missing");
        facts.qemu = Some(false);
        assert!(InstallOffers::offer(MissingPart::VmPackages, &facts).is_some(), "qemu alone is enough");
    }

    #[test]
    fn firewall_and_password_login_are_offered_with_any_sudo() {
        assert_eq!(InstallOffers::offer(MissingPart::Firewall, &linux(SudoAccess::None)), None);
        let offer = InstallOffers::offer(MissingPart::PasswordLogin, &linux(SudoAccess::Passwordless));
        assert_eq!(offer, Some(InstallOffer::new("password_login", false)));
    }

    #[test]
    fn autostart_needs_a_box_and_a_false_answer() {
        let mut facts = linux(SudoAccess::Password);
        facts.home = "/home/build".into();
        assert_eq!(InstallOffers::offer(MissingPart::Autostart, &facts), None, "not asked");
        facts.autostart = Some(false);
        assert!(InstallOffers::offer(MissingPart::Autostart, &facts).is_some());
        facts.autostart = Some(true);
        assert_eq!(InstallOffers::offer(MissingPart::Autostart, &facts), None);
    }

    #[test]
    fn package_managers_are_known_by_name_only() {
        assert_eq!(PackageManager::from_raw("apt"), Some(PackageManager::Apt));
        assert_eq!(PackageManager::from_raw("emerge"), None);
    }
}
