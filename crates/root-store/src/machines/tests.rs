use super::*;
use crate::apps::AppStateStore;
use crate::bundles::ChatAccessStore;
use crate::commands::CommandStore;
use crate::db::{Database, Migrations};
use crate::enrollments::{EnrollmentError, EnrollmentStore};
use crate::gpu_booking::{GpuBookingStore, GpuRoom};
use crate::ssh_keys::{ParsedSshKey, SshKeyStore};
use std::collections::HashMap;

const NOW: i64 = 1_800_000_000;

pub(super) fn sample_heartbeat() -> HeartbeatRequest {
    serde_json::from_value(serde_json::json!({
        "facts": {
            "os": "macos",
            "arch": "arm64",
            "cpu_cores": 10,
            "ram_total_mb": 65536,
            "disk_total_gb": 1000,
            "free_ram_mb": 50000,
            "free_disk_gb": 800,
            "gpu": [],
            "capabilities": {
                "vm": true,
                "container": false,
                "gpu_in_vm": false,
                "gpu_in_container": false
            }
        },
        "workloads": [{
            "id": "wl-1",
            "name": "demo",
            "kind": "vm",
            "state": "running",
            "cpu": 2,
            "ram_mb": 4096,
            "disk_gb": 50,
            "gpu_mode": "none"
        }]
    }))
    .expect("valid sample heartbeat")
}

fn setup() -> (Database, MachineStore) {
    let db = Database::open_in_memory().expect("open db");
    Migrations::migrate(&db).expect("migrate");
    let store = MachineStore::new(&db);
    (db, store)
}

#[test]
fn enroll_authenticate_endpoint_set_ip_and_remove() {
    let (_db, machines) = setup();
    machines
        .enroll("mini", "hash-1", "sealed", Some("10.0.0.5"), NOW)
        .expect("enroll");
    assert_eq!(
        machines
            .enroll("mini", "hash-2", "sealed", None, NOW)
            .unwrap_err(),
        MachineError::Exists
    );
    assert_eq!(
        machines.authenticate("hash-1").expect("auth").as_deref(),
        Some("mini")
    );
    assert_eq!(machines.authenticate("hash-x").expect("unknown"), None);
    assert_eq!(
        machines.endpoint("mini").expect("endpoint"),
        Some(AgentEndpoint {
            ip: "10.0.0.5".to_owned(),
            port: 9101,
            sealed_command_token: "sealed".to_owned(),
        })
    );

    machines.set_ip("mini", "10.0.0.99").expect("set_ip");
    assert_eq!(
        machines.endpoint("mini").expect("endpoint").unwrap().ip,
        "10.0.0.99"
    );

    machines.remove("mini").expect("remove");
    assert_eq!(machines.authenticate("hash-1").expect("gone"), None);
    assert_eq!(machines.remove("mini").unwrap_err(), MachineError::NotFound);
}

#[test]
fn heartbeat_stores_facts_replaces_workloads_and_preserves_ip_when_none() {
    let (_db, machines) = setup();
    machines
        .enroll("mini", "h", "sealed", None, NOW)
        .expect("enroll");
    machines
        .record_heartbeat("mini", &sample_heartbeat(), Some("192.0.2.7"), NOW)
        .expect("hb1");

    let seen = machines.get("mini", NOW).expect("get");
    assert_eq!(seen.state, "online");
    assert_eq!(seen.os.as_deref(), Some("macos"));
    assert_eq!(seen.ip.as_deref(), Some("192.0.2.7"));
    assert_eq!(seen.workloads.len(), 1);
    assert_eq!(seen.workloads[0].id, "wl-1");

    let mut empty_hb = sample_heartbeat();
    empty_hb.workloads.clear();
    machines
        .record_heartbeat("mini", &empty_hb, None, NOW)
        .expect("hb2");
    let after = machines.get("mini", NOW).expect("get2");
    assert!(after.workloads.is_empty());
    assert_eq!(after.ip.as_deref(), Some("192.0.2.7"));
}

#[test]
fn state_turns_offline_online_and_busy() {
    let (_db, machines) = setup();
    machines
        .enroll("mini", "h", "sealed", None, NOW)
        .expect("enroll");
    assert_eq!(machines.get("mini", NOW).expect("never seen").state, "offline");

    machines
        .record_heartbeat("mini", &sample_heartbeat(), None, NOW)
        .expect("hb");
    assert_eq!(machines.get("mini", NOW + 30).expect("30s").state, "online");
    assert_eq!(machines.get("mini", NOW + 45).expect("45s").state, "online");
    assert_eq!(machines.get("mini", NOW + 46).expect("46s").state, "offline");

    let mut busy_hb = sample_heartbeat();
    busy_hb.workloads[0].state = "provisioning".to_owned();
    machines
        .record_heartbeat("mini", &busy_hb, None, NOW)
        .expect("busy hb");
    assert_eq!(machines.get("mini", NOW).expect("busy").state, "busy");
}

#[test]
fn observation_window_pending_and_deadline_confirm_offline() {
    let (db, _) = setup();
    let machines = MachineStore::with_options(&db, None, Some(NOW));
    machines
        .enroll("silent", "h1", "sealed", None, NOW)
        .expect("enroll silent");
    machines
        .enroll("old", "h2", "sealed", None, NOW - 61)
        .expect("enroll old");
    machines
        .record_heartbeat("old", &sample_heartbeat(), None, NOW - 60)
        .expect("old hb");

    for id in ["silent", "old"] {
        let m = machines.get(id, NOW + 1).expect("get");
        assert_eq!(m.state, "offline");
        assert!(m.state_pending);
    }

    // Current heartbeat ends state_pending.
    machines
        .record_heartbeat("silent", &sample_heartbeat(), None, NOW + 1)
        .expect("current hb");
    let current = machines.get("silent", NOW + 2).expect("current");
    assert_eq!(current.state, "online");
    assert!(!current.state_pending);

    // Stale current heartbeat after observation window is offline, NOT pending.
    let stale = machines
        .get("silent", NOW + MachineStates::OBSERVATION_SECONDS + 2)
        .expect("stale");
    assert_eq!(stale.state, "offline");
    assert!(!stale.state_pending);

    // Deadline confirms offline for never-seen machine.
    let deadline = machines
        .get("old", NOW + MachineStates::OBSERVATION_SECONDS)
        .expect("deadline");
    assert_eq!(deadline.state, "offline");
    assert!(!deadline.state_pending);
}

#[test]
fn hostile_sql_injection_strings_are_stored_as_plain_text() {
    let (db, machines) = setup();
    let hostile = "x'; DROP TABLE machines; --";
    machines
        .enroll("mini", hostile, "sealed", Some(hostile), NOW)
        .expect("enroll");
    assert_eq!(
        machines.authenticate(hostile).expect("auth").as_deref(),
        Some("mini")
    );
    assert_eq!(
        machines.get("mini", NOW).expect("get").ip.as_deref(),
        Some(hostile)
    );
    machines.rename("mini", hostile).expect("rename");
    assert_eq!(machines.get("mini", NOW).expect("get").name, hostile);
    assert_eq!(
        db.query("SELECT COUNT(*) AS n FROM machines", &[]).expect("q")[0].int("n"),
        1
    );
}

#[test]
fn remove_cascades_workloads_commands_and_manual_satellite_stores() {
    let (db, machines) = setup();
    machines
        .enroll("mini", "h", "sealed", Some("10.0.0.5"), NOW)
        .expect("enroll");
    machines
        .record_heartbeat("mini", &sample_heartbeat(), None, NOW)
        .expect("hb");
    CommandStore::new(&db)
        .create("cmd-1", "mini", None, "stop", &HashMap::new(), "k", NOW)
        .expect("cmd");
    SshKeyStore::new(&db)
        .add(
            &ParsedSshKey {
                key_type: "ssh-ed25519".to_owned(),
                blob: "AAA".to_owned(),
                comment: "me".to_owned(),
                fingerprint: "SHA256:fp".to_owned(),
            },
            "k-1",
            "wl-1",
            "mini",
            NOW,
        )
        .expect("ssh key");
    AppStateStore::new(&db)
        .record_intent("openclaw", "wl-1", "mini", NOW)
        .expect("app");
    GpuBookingStore::new(&db)
        .book(
            "mini",
            "wl-1",
            4,
            &GpuRoom {
                announces_limit: true,
                total_gb: Some(16),
                booked_gb: 0,
            },
            NOW,
        )
        .expect("gpu");
    ChatAccessStore::new(&db)
        .set("mini/wl-1", "sealed", 9200, NOW)
        .expect("chat");

    machines.remove("mini").expect("remove");

    assert_eq!(
        db.query("SELECT COUNT(*) AS n FROM workloads", &[]).expect("q")[0].int("n"),
        0
    );
    assert!(CommandStore::new(&db).get("cmd-1").expect("cmd").is_none());
    assert!(SshKeyStore::new(&db)
        .list("wl-1", "mini")
        .expect("ssh")
        .is_empty());
    assert!(AppStateStore::new(&db)
        .records("mini")
        .expect("apps")
        .is_empty());
    assert_eq!(GpuBookingStore::new(&db).booked_gb("mini").expect("gpu"), 0);
    assert!(ChatAccessStore::new(&db)
        .get("mini/wl-1")
        .expect("chat")
        .is_none());
}

#[test]
fn rename_preserves_id_and_enforces_nfc_case_insensitive_uniqueness() {
    let (db, machines) = setup();
    machines
        .enroll("mini", "h1", "sealed", None, NOW)
        .expect("mini");
    machines
        .enroll("dgx", "h2", "sealed", None, NOW)
        .expect("dgx");

    machines
        .rename("mini", "Luca's PC (RTX)")
        .expect("tricky legal name");
    let seen = machines.get("mini", NOW).expect("get");
    assert_eq!(seen.id, "mini");
    assert_eq!(seen.name, "Luca's PC (RTX)");

    machines.rename("dgx", "Mac Studio").expect("rename dgx");
    assert_eq!(
        machines.rename("mini", "mac STUDIO").unwrap_err(),
        MachineError::Exists
    );
    // Changing own capitalization is allowed.
    machines.rename("dgx", "MAC studio").expect("own case");
    assert_eq!(machines.get("dgx", NOW).expect("get").name, "MAC studio");

    assert_eq!(
        machines.rename("nobody", "free-name").unwrap_err(),
        MachineError::NotFound
    );

    assert_eq!(
        EnrollmentStore::new(&db)
            .create("mac studio", None, NOW)
            .unwrap_err(),
        EnrollmentError::MachineExists
    );
}
