use super::*;
use std::process::Command;

const HOME: &str = "/home/build/metaservice-box";

fn script(part: MissingPart, user: &str) -> String {
    InstallMissingScripts::script(part, user, HOME)
}

#[test]
fn the_sudo_command_never_holds_a_password_and_the_script_is_one_quoted_argument() {
    let command = InstallMissingScripts::sudo_command("echo 'hi'", true);
    assert_eq!(command, "LC_ALL=C LANGUAGE=C sudo -S -p '' -- sh -c 'echo '\\''hi'\\'''");
    assert!(InstallMissingScripts::sudo_command("true", false).contains("sudo -n -p ''"));
}

#[test]
fn the_incus_script_installs_initialises_only_when_needed_and_adds_the_user_to_the_admin_group() {
    let text = script(MissingPart::VmTool, "build");
    for part in [
        "DEBIAN_FRONTEND=noninteractive",
        "apt-get -y",
        "aptget install incus",
        "incus admin init --minimal",
        "profile device list default",
        "usermod -a -G incus-admin 'build'",
        "ms-done",
    ] {
        assert!(text.contains(part), "{part}");
    }
    assert!(text.contains("if ! incus profile device list default"), "init only when the server is not set up yet");
    assert!(text.contains("Candidate:"), "a system without an Incus package is told so first");
}

#[test]
fn the_python_script_installs_python3() {
    let text = script(MissingPart::Python, "build");
    assert!(text.contains("aptget install python3"));
    assert!(!text.contains("incus"));
}

#[test]
fn the_vm_packages_script_is_fixed_text_and_names_the_packages_and_modules() {
    let text = script(MissingPart::VmPackages, "build");
    assert_eq!(text, script(MissingPart::VmPackages, "someone-else"), "the script holds nothing from the request");
    for part in [
        "qemu-system-x86",
        "qemu-system-arm",
        "qemu-utils",
        "qemu-system-modules-spice",
        "ovmf",
        "qemu-efi-aarch64",
        "apt-get -y",
        "for module in kvm_amd kvm_intel",
        "modprobe \"$module\"",
        "[ -e /dev/kvm ]",
        InstallMissingScripts::DONE_MARKER,
    ] {
        assert!(text.contains(part), "{part}");
    }
    assert!(!text.contains("kvm_amd kvm_intel\n"), "the modules are tried one by one, not as one name");
}

#[test]
fn a_user_name_is_quoted_in_the_script() {
    assert!(script(MissingPart::VmTool, "a$b").contains("'a$b'"));
}

#[test]
fn every_script_is_accepted_by_the_shell() {
    for part in MissingPart::ALL {
        let text = InstallMissingScripts::script(part, "build", "build-box");
        let status = Command::new("/bin/sh").args(["-n", "-c", &text]).status().expect("sh runs");
        assert!(status.success(), "{part:?} must be valid shell");
    }
}

#[test]
fn the_mac_and_security_scripts_are_picked_by_part() {
    let mac = InstallMissingScripts::script_on(MissingPart::VmTool, "m", "/Users/m/metaservice-box", true, 22);
    assert!(mac.contains("pkgutil --check-signature"));
    let firewall = InstallMissingScripts::script_on(MissingPart::Firewall, "m", HOME, false, 2222);
    assert!(firewall.contains("ufw allow 2222/tcp"));
    let login = InstallMissingScripts::script_on(MissingPart::PasswordLogin, "m", HOME, false, 22);
    assert!(login.contains("passwordauthentication no"));
}
