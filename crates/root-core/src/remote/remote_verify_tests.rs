use super::*;
use crate::remote::missing::apple_container_script::AppleContainerScript;
use crate::remote::missing::firewall_script::FirewallScript;
use crate::remote::missing::install_missing_scripts::InstallMissingScripts;
use crate::remote::remote_facts::RemoteProbe;

const MAC: &str = "os=Darwin\narch=arm64\nuser=mac\nversion=macOS 26\nchip=Apple M2\nram_mb=16384\ndisk_free_gb=242\ntool=container\ntool=python3\nsudo=password\nport_9101=free\n";
const LINUX: &str = "os=Linux\narch=x86_64\nuser=build\nversion=Ubuntu 24.04\nram_mb=32000\nkvm=yes\ndisk_free_gb=400\ntool=incus\nsudo=none\nport_9101=free\n";
const MAC_NO_CONTAINER: &str = "os=Darwin\narch=arm64\nuser=u\nversion=macOS 27\nchip=Apple M5\nram_mb=36864\ndisk_free_gb=396\ntool=python3\nsudo=password\nport_9101=free\n";

fn facts(text: &str) -> RemoteFacts {
    RemoteProbe::parse(text).expect("valid facts")
}

fn builds(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| (*s).to_string()).collect()
}

fn row<'a>(result: &'a RemoteVerification, id: &str) -> &'a Requirement {
    result.requirements.iter().find(|r| r.id == id).expect("row exists")
}

#[test]
fn ready_mac_can_be_added_and_may_get_its_own_user() {
    let result = RemoteVerify::run(&facts(MAC), "SHA256:abc", &builds(&["darwin-arm64"]), "http://192.168.100.40:9102");
    assert!(result.can_add);
    assert_eq!(result.isolation, vec!["folder", "dedicated_user"]);
    let ids: Vec<&str> = result.requirements.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, vec!["login", "system", "agent", "memory", "disk", "vm_support", "vm_tool", "python", "admin", "port", "parent"]);
    assert!(result.requirements.iter().all(|r| r.ok));
    assert!(row(&result, "login").detail.contains("SHA256:abc"));
    assert_eq!(result.system, "macOS 26 · Apple M2 · arm64");
}

#[test]
fn without_matching_program_nothing_can_be_added() {
    let result = RemoteVerify::run(&facts(LINUX), "SHA256:abc", &builds(&["darwin-arm64"]), "http://192.168.100.40:9102");
    assert!(!result.can_add);
    assert!(!row(&result, "agent").ok);
    assert!(row(&result, "agent").detail.contains("linux-x86_64"));
    assert_eq!(result.isolation, vec!["folder"]);
}

#[test]
fn missing_linux_program_points_to_build_script() {
    let fix = "Run scripts/build-linux-helpers.sh on the parent's computer, then check again.";
    for arch in ["x86_64", "aarch64"] {
        let text = format!("os=Linux\narch={arch}\nuser=u\nport_9101=free\n");
        let result = RemoteVerify::run(&facts(&text), "SHA256:abc", &builds(&["darwin-arm64"]), "http://x:9102");
        assert_eq!(row(&result, "agent").fix.as_deref(), Some(fix), "{arch}");
    }
}

#[test]
fn missing_mac_program_keeps_its_own_sentence() {
    let result = RemoteVerify::run(&facts(MAC), "SHA256:abc", &builds(&[]), "http://x:9102");
    let fix = row(&result, "agent").fix.as_deref().unwrap_or("");
    assert!(fix.contains("darwin-arm64"));
    assert!(!fix.contains("build-linux-helpers"));
}

#[test]
fn every_missing_requirement_is_cross_that_blocks_and_says_what_to_do() {
    let poor = "os=Linux\narch=aarch64\nuser=u\nram_mb=2048\nkvm=no\ndisk_free_gb=5\nsudo=none\nport_9101=free\n";
    let result = RemoteVerify::run(&facts(poor), "SHA256:abc", &builds(&["linux-arm64"]), "http://x:9102");
    assert!(!result.can_add);
    for id in ["memory", "disk", "vm_tool", "python"] {
        assert!(!row(&result, id).ok, "{id}");
        assert!(!row(&result, id).fix.as_deref().unwrap_or("").is_empty(), "{id} must say what to do");
    }
    assert!(row(&result, "admin").ok);
    assert!(row(&result, "admin").fix.is_none());
}

#[test]
fn passing_row_has_nothing_to_fix() {
    let result = RemoteVerify::run(&facts(MAC), "SHA256:abc", &builds(&["darwin-arm64"]), "http://x:9102");
    assert!(result.requirements.iter().all(|r| r.fix.is_none()));
}

#[test]
fn linux_computer_without_kvm_can_still_be_added_as_containers_only() {
    let no_kvm = LINUX.replace("kvm=yes", "kvm=no").replace("tool=incus\n", "tool=incus\ntool=python3\n");
    let result = RemoteVerify::run(&facts(&no_kvm), "SHA256:abc", &builds(&["linux-x86_64"]), "http://x:9102");
    assert!(result.can_add);
    assert!(row(&result, "vm_support").ok);
    assert!(row(&result, "vm_support").detail.contains("Containers only"));
    assert!(row(&result, "vm_support").fix.as_deref().unwrap_or("").contains("modprobe"));

    let with_kvm = RemoteVerify::run(&facts(&no_kvm.replace("kvm=no", "kvm=yes")), "SHA256:abc", &builds(&["linux-x86_64"]), "http://x:9102");
    assert!(row(&with_kvm, "vm_support").detail.contains("VMs and containers"));
}

#[test]
fn linux_computer_without_incus_is_told_how_to_install_it() {
    let no_incus = LINUX.replace("tool=incus\n", "tool=python3\n");
    let result = RemoteVerify::run(&facts(&no_incus), "SHA256:abc", &builds(&["linux-x86_64"]), "http://x:9102");
    assert!(result.can_add);
    assert!(!row(&result, "vm_tool").ok);
    assert!(row(&result, "vm_tool").fix.as_deref().unwrap_or("").contains("incus"));
    assert!(!row(&result, "vm_tool").detail.contains("tick"));
}

#[test]
fn ready_linux_computer_can_be_added() {
    let ready = LINUX.replace("tool=incus\n", "tool=incus\ntool=python3\n");
    let result = RemoteVerify::run(&facts(&ready), "SHA256:abc", &builds(&["linux-x86_64"]), "http://x:9102");
    assert!(result.can_add);
}

#[test]
fn our_own_program_on_port_does_not_block() {
    let ours = RemoteVerify::run(
        &facts(&MAC.replace("port_9101=free", "port_9101=ours")),
        "SHA256:abc",
        &builds(&["darwin-arm64"]),
        "http://192.168.100.40:9102",
    );
    assert!(ours.can_add);
    assert!(row(&ours, "port").ok);
    assert!(row(&ours, "port").detail.contains("replaces it"));
}

#[test]
fn busy_port_blocks_and_unknown_port_does_not() {
    let busy = RemoteVerify::run(
        &facts(&MAC.replace("port_9101=free", "port_9101=busy")),
        "SHA256:abc",
        &builds(&["darwin-arm64"]),
        "http://192.168.100.40:9102",
    );
    assert!(!busy.can_add);
    assert!(!row(&busy, "port").ok);
    assert!(row(&busy, "port").fix.as_deref().unwrap_or("").contains("9101"));

    let unknown = RemoteVerify::run(
        &facts(&MAC.replace("port_9101=free\n", "")),
        "SHA256:abc",
        &builds(&["darwin-arm64"]),
        "http://192.168.100.40:9102",
    );
    assert!(unknown.can_add);
}

#[test]
fn parent_reached_through_ssh_connection() {
    let result = RemoteVerify::run(&facts(MAC), "SHA256:abc", &builds(&["darwin-arm64"]), "http://127.0.0.1:9102");
    assert!(result.can_add);
    assert!(row(&result, "parent").ok);
    assert!(row(&result, "parent").detail.contains("http://127.0.0.1:9102"));
    assert!(!row(&result, "parent").detail.contains("ROOT_AGENT_BIND"));
}

#[test]
fn unsupported_system_blocks() {
    let all_builds = builds(&["freebsd-amd64", "linux-riscv64", "darwin-i386"]);
    for text in ["os=FreeBSD\narch=amd64\n", "os=Linux\narch=riscv64\n", "os=Darwin\narch=i386\n"] {
        let result = RemoteVerify::run(&facts(text), "SHA256:abc", &all_builds, "http://x:9102");
        assert!(!row(&result, "system").ok, "{text}");
        assert!(!result.can_add, "{text}");
    }
}

#[test]
fn intel_mac_cannot_run_vms() {
    let intel = RemoteVerify::run(
        &facts("os=Darwin\narch=x86_64\nuser=u\nport_9101=free\n"),
        "SHA256:abc",
        &builds(&["darwin-x86_64"]),
        "http://x:9102",
    );
    assert!(!row(&intel, "vm_support").ok);
    assert!(row(&intel, "vm_support").detail.contains("Apple Silicon"));
}

#[test]
fn mac_without_apple_container_can_still_be_added() {
    let result = RemoteVerify::run(&facts(MAC_NO_CONTAINER), "SHA256:abc", &builds(&["darwin-arm64"]), "http://x:9102");
    assert!(result.can_add);
    assert!(!row(&result, "vm_tool").ok);
}

#[test]
fn apple_container_install_offers_and_script() {
    let offer = InstallOffers::offer(MissingPart::VmTool, &facts(MAC_NO_CONTAINER)).expect("offer");
    assert!(offer.needs_password);

    let there = facts(&format!("{MAC_NO_CONTAINER}tool=container\n"));
    assert!(InstallOffers::offer(MissingPart::VmTool, &there).is_none());

    let no_sudo = facts(&MAC_NO_CONTAINER.replace("sudo=password", "sudo=none"));
    assert!(InstallOffers::offer(MissingPart::VmTool, &no_sudo).is_none());

    let intel = facts(&MAC_NO_CONTAINER.replace("arch=arm64", "arch=x86_64"));
    assert!(InstallOffers::offer(MissingPart::VmTool, &intel).is_none());

    let script = InstallMissingScripts::script_on(MissingPart::VmTool, "u", "/Users/u/metaservice-box", true, 22);
    let check = script.find("pkgutil --check-signature").expect("pkgutil");
    let install = script.find("installer -pkg").expect("installer");
    assert!(check < install);
    assert!(script.contains(&AppleContainerScript::package_url()));
    assert!(script.contains(InstallMissingScripts::DONE_MARKER));
    assert!(!script.contains("apt-get"));
    assert!(!script.contains("rm -rf /"));

    let linux_script = InstallMissingScripts::script_on(MissingPart::VmTool, "u", "/home/u/box", false, 22);
    assert!(linux_script.contains("incus"));
    assert!(!linux_script.contains("pkgutil"));
}

#[test]
fn apple_container_restart_checks_box_path() {
    let script = AppleContainerScript::script("luca", "/Users/luca/metaservice-box");
    assert!(script.contains("sudo -u 'luca' sh '/Users/luca/metaservice-box/start.sh'"));
    assert!(!AppleContainerScript::script("luca", "/x; rm -rf ~").contains("start.sh"));
}

#[test]
fn firewall_scripts() {
    let script = FirewallScript::script(false, 2222);
    assert!(script.find("ufw allow 2222/tcp").expect("allow") < script.find("ufw --force enable").expect("enable"));
    assert!(script.contains(InstallMissingScripts::DONE_MARKER));

    let forwarded = FirewallScript::script(false, 1003);
    let f_allow = forwarded.find("ufw allow 1003/tcp").expect("forward allow");
    let l_allow = forwarded.find("ufw allow $listen_port/tcp").expect("listen allow");
    let enable = forwarded.find("ufw --force enable").expect("enable");
    assert!(f_allow < l_allow && l_allow < enable);
    assert!(forwarded.contains("ss -tln"));
    assert!(forwarded.contains("grep -q \"$listen_port/tcp\""));

    let mac_script = FirewallScript::script(true, 22);
    assert!(mac_script.contains("socketfilterfw --setglobalstate on"));
    assert!(mac_script.contains("--getglobalstate"));
    assert!(!mac_script.contains("ufw"));

    assert!(FirewallScript::script(false, 999_999).contains("ufw allow 65535/tcp"));
    assert!(InstallMissingScripts::script_on(MissingPart::Firewall, "u", "b", true, 22).contains("socketfilterfw"));
}
