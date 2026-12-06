use super::*;
use crate::installs::InstallOffer;
use crate::remote::remote_facts::RemoteProbe;
use crate::remote::remote_verify::{RemoteVerification, RemoteVerify};
use std::collections::BTreeSet;

const MAC: &str = "os=Darwin\narch=arm64\nuser=mac\nhome=/Users/mac\nversion=macOS 26\nchip=Apple M2\nram_mb=16384\ndisk_free_gb=242\ntool=container\ntool=python3\nsudo=password\nport_9101=free\n";
const LINUX: &str = "os=Linux\narch=x86_64\nuser=build\nhome=/home/build\nversion=Ubuntu 24.04\nram_mb=32000\nkvm=yes\nqemu=yes\ndisk_free_gb=400\ntool=incus\ntool=python3\npkg=apt\nsudo=password\nport_9101=free\n";

fn check(text: &str) -> RemoteVerification {
    let builds: BTreeSet<String> = ["darwin-arm64", "linux-x86_64"].iter().map(|b| b.to_string()).collect();
    RemoteVerify::run(&RemoteProbe::parse(text).unwrap(), "SHA256:a", &builds, "http://x:9102")
}

fn row(text: &str) -> Option<Requirement> {
    check(text).requirements.into_iter().find(|r| r.id == Autostart::ROW_ID)
}

fn offer() -> Option<InstallOffer> {
    Some(InstallOffer::new("autostart", true))
}

/// The check only answers when a box of ours is there, so a computer being added has nothing to be told about its boot service.
#[test]
fn a_computer_that_did_not_answer_has_no_row_at_all() {
    assert_eq!(RemoteProbe::parse(MAC).unwrap().autostart, None);
    assert!(row(MAC).is_none());
    assert!(row(LINUX).is_none());
}

#[test]
fn a_registered_helper_is_a_plain_tick() {
    let registered = row(&format!("{LINUX}autostart=yes\n")).unwrap();
    assert!(registered.ok);
    assert_eq!(registered.label, "Starts at boot");
    assert_eq!(registered.detail, Autostart::REGISTERED_DETAIL);
    assert_eq!(registered.fix, None);
    assert_eq!(registered.install, None);
    assert!(RemoteVerify::OPTIONAL_ROWS.contains(&Autostart::ROW_ID), "the panel may warn about it, but it never blocks adding a computer");
}

#[test]
fn an_unregistered_helper_says_it_shows_offline_and_offers_the_install() {
    let text = format!("{LINUX}autostart=no\n");
    let missing = row(&text).unwrap();
    assert_eq!(missing.detail, "This computer's helper is not registered to start at boot, so it shows offline after a restart.");
    assert_eq!(missing.install, offer());
    let fix = missing.fix.unwrap();
    assert!(fix.contains("start.sh"), "{fix}");
    assert!(check(&text).can_add, "a machine that works is never stopped by this row");
}

/// A Mac is allowed, because this part is a file for launchd and not a package; everything else still waits for apt and sudo.
#[test]
fn a_mac_and_a_linux_computer_with_apt_are_offered_it_and_nothing_else_is() {
    assert_eq!(row(&format!("{MAC}autostart=no\n")).unwrap().install, offer());
    let passwordless = row(&format!("{}autostart=no\n", MAC.replace("sudo=password", "sudo=passwordless"))).unwrap();
    assert_eq!(passwordless.install.unwrap().needs_password, false);
    let no_sudo = row(&format!("{}autostart=no\n", MAC.replace("sudo=password", "sudo=none"))).unwrap();
    assert_eq!(no_sudo.install, None, "a login without sudo cannot write it");
    let dnf = row(&format!("{}autostart=no\n", LINUX.replace("pkg=apt", "pkg=dnf"))).unwrap();
    assert_eq!(dnf.install, None, "dnf is not built");
    let no_home = row(&format!("{}autostart=no\n", LINUX.replace("home=/home/build\n", ""))).unwrap();
    assert_eq!(no_home.install, None, "a box path this parent cannot write is never offered");
}
