use super::*;

const MAC: &str = "os=Darwin\narch=arm64\nuser=mac\nhost=Macs-Mini\nhome=/Users/mac\nversion=macOS 26.6.2\nchip=Apple M2 Pro\ncpu=10\nram_mb=16384\ndisk_free_gb=242\ntool=container\ntool=python3\ntool=curl\ntool=tar\nsudo=password\nport_9101=free";
const LINUX: &str = "os=Linux\narch=x86_64\nuser=build\nhome=/home/build\nversion=Ubuntu 24.04.1 LTS\nchip=Intel(R) Xeon(R) CPU E5-2680 v4 @ 2.40GHz\ncpu=8\nram_mb=32108\nkvm=yes\ndisk_free_gb=412\ntool=incus\ntool=curl\nsudo=passwordless\nport_9101=free";

fn tools(list: &[&str]) -> BTreeSet<String> {
    list.iter().map(|t| t.to_string()).collect()
}

#[test]
fn a_real_mac_answer_is_read() {
    let facts = RemoteProbe::parse(MAC).unwrap();
    assert_eq!(
        [&facts.os, &facts.arch, &facts.user, &facts.home, &facts.version, &facts.chip],
        [&"Darwin".to_string(), &"arm64".into(), &"mac".into(), &"/Users/mac".into(), &"macOS 26.6.2".into(), &"Apple M2 Pro".into()]
    );
    assert_eq!(facts.hostname, "Macs-Mini");
    assert_eq!([facts.cpu_cores, facts.ram_mb, facts.disk_free_gb], [Some(10), Some(16384), Some(242)]);
    assert_eq!(facts.tools, tools(&["container", "python3", "curl", "tar"]));
    assert_eq!(facts.sudo, SudoAccess::Password);
    assert_eq!(facts.port_9101_free, Some(true));
    assert!(facts.is_mac());
    assert_eq!(facts.agent_build(), "darwin-arm64");
    assert_eq!(facts.kvm, None);
}

#[test]
fn a_linux_answer_is_read() {
    let facts = RemoteProbe::parse(LINUX).unwrap();
    assert_eq!(facts.kvm, Some(true));
    assert_eq!(facts.sudo, SudoAccess::Passwordless);
    assert_eq!(facts.tools, tools(&["incus", "curl"]));
    assert_eq!(facts.agent_build(), "linux-x86_64");
    assert_eq!(RemoteProbe::parse("os=Linux\narch=aarch64\n").unwrap().agent_build(), "linux-arm64");
}

#[test]
fn answer_without_an_os_or_a_chip_type_is_useless() {
    assert!(RemoteProbe::parse("").is_none());
    assert!(RemoteProbe::parse("os=Linux\n").is_none());
    assert!(RemoteProbe::parse("arch=arm64\n").is_none());
    assert!(RemoteProbe::parse("hello\nworld\n").is_none());
}

#[test]
fn text_from_another_computer_is_cut_to_a_short_printable_line() {
    let hostile = format!(
        "os=Linux\narch=x86_64\nversion={}\nchip=Bad\u{1B}[31mred\u{7}\u{0}\ntool=rm\ntool=incus\nsudo=root\nunknown=1\nram_mb=lots\n",
        "A".repeat(500)
    );
    let facts = RemoteProbe::parse(&hostile).unwrap();
    assert_eq!(facts.version.chars().count(), 120);
    assert_eq!(facts.chip, "Bad[31mred");
    assert_eq!(facts.tools, tools(&["incus"]), "only the tools we look for");
    assert_eq!(facts.sudo, SudoAccess::None, "an unknown sudo word counts as none");
    assert_eq!(facts.ram_mb, None);
}

#[test]
fn the_probe_only_reads() {
    let script = RemoteProbe::script();
    let commands: Vec<&str> = script.split('\n').skip(1).collect();
    let commands = commands.join("\n");
    for word in [
        "rm ", "mv ", "chmod", "chown", "mkdir", "touch", "tee ", ">>", "curl -", "wget", "apt install", "apt-get install", "apt-get update",
        "dnf install", "brew", "launchctl", "systemctl",
    ] {
        assert!(!commands.contains(word), "the probe must not contain {word}");
    }
    assert!(!commands.contains(" > "), "no redirect to a file (only to /dev/null, written without spaces)");
}

#[test]
fn the_probe_only_looks_for_the_package_manager_and_never_runs_it() {
    let script = RemoteProbe::script();
    let line = script.split('\n').find(|l| l.contains("command -v \"${manager%%:*}\""));
    assert!(line.is_some(), "the package manager is found with command -v only");
    assert!(!script.contains("sudo apt"));
}

#[test]
fn the_probe_looks_in_the_usual_tool_folders_because_an_ssh_shell_has_a_short_path() {
    let script = RemoteProbe::script();
    for folder in ["/usr/local/bin", "/opt/homebrew/bin", "/snap/bin"] {
        assert!(script.contains(folder), "{folder}");
    }
    assert!(script.starts_with("PATH=\"$PATH:"), "the path is widened before any tool is looked for");
}

#[test]
fn the_port_answer_says_whether_the_program_there_is_ours() {
    let ours = RemoteProbe::parse(&MAC.replace("port_9101=free", "port_9101=ours")).unwrap();
    assert_eq!([ours.port_9101_free, Some(ours.port_9101_ours)], [Some(true), Some(true)]);
    let other = RemoteProbe::parse(&MAC.replace("port_9101=free", "port_9101=busy")).unwrap();
    assert_eq!([other.port_9101_free, Some(other.port_9101_ours)], [Some(false), Some(false)]);
}

#[test]
fn the_probe_script_asks_for_every_fact_the_parser_reads() {
    let script = RemoteProbe::script();
    for key in ["os=", "arch=", "user=", "host=", "home=", "version=", "chip=", "cpu=", "ram_mb=", "disk_free_gb=", "kvm=", "virt=", "qemu=", "tool=", "sudo=", "port_9101="] {
        assert!(script.contains(&format!("echo \"{key}")), "{key}");
    }
}

#[test]
fn virtualization_and_qemu_are_read_from_a_yes_or_no() {
    let facts = RemoteProbe::parse("os=Linux\narch=x86_64\nkvm=no\nvirt=yes\nqemu=no\n").unwrap();
    assert_eq!([facts.virt, facts.qemu], [Some(true), Some(false)]);
    let other = RemoteProbe::parse("os=Linux\narch=x86_64\nvirt=no\nqemu=yes\n").unwrap();
    assert_eq!([other.virt, other.qemu], [Some(false), Some(true)]);
    assert_eq!(other.kvm, None, "a fact the answer did not hold stays unknown, never false");
}

#[test]
fn an_unknown_or_missing_answer_is_not_a_made_up_no() {
    let unknown = RemoteProbe::parse("os=Linux\narch=aarch64\nvirt=unknown\nqemu=maybe\n").unwrap();
    assert_eq!(unknown.virt, None);
    assert_eq!(unknown.qemu, None);
    let absent = RemoteProbe::parse("os=Linux\narch=aarch64\n").unwrap();
    assert_eq!(absent.virt, None);
    assert_eq!(absent.qemu, None);
}

#[test]
fn the_probe_names_the_virtualization_flags_and_the_qemu_programs() {
    let script = RemoteProbe::script();
    assert!(script.contains("-qwE 'svm|vmx'"), "svm on AMD, vmx on Intel");
    assert!(script.contains("qemu-system-x86_64") && script.contains("qemu-system-aarch64"));
    assert!(script.contains("echo \"virt=unknown\""), "a chip type that cannot answer says unknown instead of no");
}

/// Whether the helper comes back by itself after a restart: one file per system, looked at and never run, and only for a folder of ours.
#[test]
fn whether_the_helper_starts_at_boot_is_read_from_the_one_file_of_each_system() {
    assert_eq!(RemoteProbe::parse("os=Darwin\narch=arm64\nhome=/Users/mac\nautostart=yes\n").unwrap().autostart, Some(true));
    assert_eq!(RemoteProbe::parse("os=Linux\narch=x86_64\nhome=/home/build\nautostart=no\n").unwrap().autostart, Some(false));
    assert_eq!(RemoteProbe::parse("os=Linux\narch=x86_64\nautostart=unknown\n").unwrap().autostart, None);
    assert_eq!(RemoteProbe::parse("os=Linux\narch=x86_64\n").unwrap().autostart, None, "absent is 'did not say', never 'not registered'");
    let script = RemoteProbe::script();
    assert!(script.contains(AUTOSTART_MAC_PATH), "a LaunchAgent of the login on a Mac");
    assert!(script.contains(AUTOSTART_LINUX_PATH), "a unit file on Linux, and nothing else on both");
    assert!(script.contains(&format!("[ -d \"$HOME/{BOX_FOLDER_NAME}\" ]")), "only asked when a box of ours is there");
}

/// The box is the folder the install makes, next to the home folder; a computer that did not say where its home is has none.
#[test]
fn the_box_is_the_install_folder_of_that_computer() {
    assert_eq!(RemoteProbe::parse(MAC).unwrap().box_path(), "/Users/mac/metaservice-box");
    assert_eq!(RemoteProbe::parse(LINUX).unwrap().box_path(), "/home/build/metaservice-box");
    assert_eq!(RemoteFacts::new().box_path(), "");
}
