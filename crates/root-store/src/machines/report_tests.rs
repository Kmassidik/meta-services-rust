use super::tests::sample_heartbeat;
use super::*;
use crate::db::{Database, Migrations, SqlValue};

const NOW: i64 = 1_800_000_000;

fn setup() -> (Database, MachineStore) {
    let db = Database::open_in_memory().expect("open db");
    Migrations::migrate(&db).expect("migrate");
    let store = MachineStore::new(&db);
    store
        .enroll("mini", "h", "sealed", None, NOW)
        .expect("enroll mini");
    (db, store)
}

#[test]
fn agent_version_engine_and_build_kept_replaced_and_cleared() {
    let (_db, machines) = setup();
    let before = machines.get("mini", NOW).expect("before");
    assert_eq!(before.agent_version, None);
    assert_eq!(before.engine, None);

    let build_a = "ab".repeat(32);
    let mut hb = sample_heartbeat();
    hb.workloads.clear();
    hb.facts.agent_version = Some("0.2.0".to_owned());
    hb.facts.agent_build = Some(build_a.clone());
    hb.facts.engine = Some(EngineReport {
        name: "incus".to_owned(),
        version: None,
        ready: false,
    });
    machines
        .record_heartbeat("mini", &hb, None, NOW)
        .expect("hb1");

    let seen = machines.get("mini", NOW).expect("get1");
    assert_eq!(seen.agent_version.as_deref(), Some("0.2.0"));
    assert_eq!(seen.agent_build.as_deref(), Some(build_a.as_str()));
    assert_eq!(
        seen.engine,
        Some(EngineReport {
            name: "incus".to_owned(),
            version: None,
            ready: false,
        })
    );
    let engine_json: serde_json::Value =
        serde_json::to_value(seen.engine.as_ref().unwrap()).expect("json");
    assert!(engine_json["version"].is_null());

    // Clearing optional fields on next heartbeat removes old values.
    hb.facts.agent_version = None;
    hb.facts.agent_build = None;
    hb.facts.engine = None;
    machines
        .record_heartbeat("mini", &hb, None, NOW)
        .expect("hb2");
    let cleared = machines.get("mini", NOW).expect("get2");
    assert_eq!(cleared.agent_version, None);
    assert_eq!(cleared.agent_build, None);
    assert_eq!(cleared.engine, None);
}

#[test]
fn cpu_model_and_hardware_cleaned_omitted_when_absent_and_cleared() {
    let (_db, machines) = setup();
    let mut hb = sample_heartbeat();
    hb.workloads.clear();
    hb.facts.cpu_model = Some("AMD  EPYC\u{0} 7763".to_owned());
    hb.facts.hardware = Some(HardwareReport {
        system: Some("Dell  PowerEdge\u{0} R7525".to_owned()),
        core_types: Some(vec![
            CoreType {
                name: "Cortex-X925".to_owned(),
                cores: 10,
                max_mhz: Some(4004),
            },
            CoreType {
                name: "Cortex-A725".to_owned(),
                cores: 10,
                max_mhz: None,
            },
        ]),
        disks: None,
    });
    machines
        .record_heartbeat("mini", &hb, None, NOW)
        .expect("hb");

    let seen = machines.get("mini", NOW).expect("get");
    assert_eq!(seen.cpu_model.as_deref(), Some("AMD EPYC 7763"));
    let hw = seen.hardware.as_ref().expect("hw");
    assert_eq!(hw.system.as_deref(), Some("Dell PowerEdge R7525"));

    let json = serde_json::to_value(&seen).expect("to_value");
    let hw_obj = json["hardware"].as_object().expect("hw obj");
    assert!(!hw_obj.contains_key("disks"), "absent hardware part is omitted");
    let second_core = hw_obj["core_types"][1].as_object().expect("core2");
    assert!(!second_core.contains_key("max_mhz"), "absent max_mhz omitted");

    hb.facts.cpu_model = None;
    hb.facts.hardware = None;
    machines
        .record_heartbeat("mini", &hb, None, NOW)
        .expect("clear");
    let cleared_json = serde_json::to_value(machines.get("mini", NOW).expect("get")).expect("v");
    assert!(cleared_json["hardware"].is_null());
    assert!(cleared_json["cpu_model"].is_null());
}

#[test]
fn gpu_details_omitted_when_absent_and_legacy_camel_case_gpu_json_reads() {
    let (db, machines) = setup();
    let mut hb = sample_heartbeat();
    hb.workloads.clear();
    hb.facts.gpu = vec![GpuInfo {
        vendor: "nvidia".to_owned(),
        model: "NVIDIA GB10".to_owned(),
        memory_mb: None,
        architecture: None,
        compute_capability: None,
        driver_version: None,
        max_clock_mhz: None,
        uses_system_memory: Some(true),
    }];
    machines
        .record_heartbeat("mini", &hb, None, NOW)
        .expect("hb");
    let json = serde_json::to_value(machines.get("mini", NOW).expect("get")).expect("json");
    let card = json["gpu"][0].as_object().expect("card");
    assert_eq!(card.len(), 3);
    assert_eq!(card["uses_system_memory"], serde_json::json!(true));

    // Legacy Swift camelCase gpu_json row.
    db.execute(
        "UPDATE machines SET gpu_json = ? WHERE id = ?",
        &[
            SqlValue::text(r#"[{"vendor":"nvidia","model":"NVIDIA GB10","memoryMb":131072}]"#),
            SqlValue::text("mini"),
        ],
    )
    .expect("legacy gpu");
    assert_eq!(
        machines.get("mini", NOW).expect("get").gpu[0].memory_mb,
        Some(131072)
    );
}

#[test]
fn sandbox_facts_gated_by_capability_and_stopped_reason_cleared_on_running() {
    let (_db, machines) = setup();
    let mut hb = sample_heartbeat();
    hb.facts.capabilities.sandbox = true;
    hb.facts.sandbox = Some(SandboxFacts {
        engine: SandboxEngine {
            name: "firecracker".to_owned(),
            version: None,
        },
        max_running: 20,
        running: 2,
        paused: 1,
        max_vcpu: 8,
        max_ram_mb: 16384,
        max_disk_mb: 102400,
        booked: SandboxBooking {
            vcpu: 4,
            ram_mb: 4096,
            disk_mb: 20480,
        },
        templates: vec![SandboxTemplate {
            id: "base".to_owned(),
            build: "b1".to_owned(),
            ready: true,
        }],
        changes: 7,
    });
    hb.workloads[0].state = "stopped".to_owned();
    hb.workloads[0].init_mode = Some("plain".to_owned());
    hb.workloads[0].stopped_reason = Some(StoppedReasonReport {
        exit_code: Some(255),
        log_tail: "Failed to mount API filesystems.".to_owned(),
        code: None,
        message: None,
        used_gb: None,
        limit_gb: None,
    });
    machines
        .record_heartbeat("mini", &hb, None, NOW)
        .expect("hb");

    let seen = machines.get("mini", NOW).expect("get");
    assert_eq!(seen.sandbox.as_ref().unwrap().running, 2);
    let sbx_json = serde_json::to_value(seen.sandbox.as_ref().unwrap()).expect("json");
    assert!(sbx_json["engine"]["version"].is_null());
    assert_eq!(seen.workloads[0].stopped_reason.as_ref().unwrap().exit_code, Some(255));
    assert_eq!(seen.workloads[0].init_mode.as_deref(), Some("plain"));

    // Running workload drops stopped_reason, and capabilities.sandbox = false drops sandbox facts.
    hb.facts.capabilities.sandbox = false;
    hb.workloads[0].state = "running".to_owned();
    hb.workloads[0].init_mode = None;
    machines
        .record_heartbeat("mini", &hb, None, NOW)
        .expect("hb2");
    let running = machines.get("mini", NOW).expect("get2");
    assert!(running.sandbox.is_none());
    assert!(running.workloads[0].stopped_reason.is_none());
    let wl_json = serde_json::to_value(&running.workloads[0]).expect("wl json");
    assert!(wl_json["stopped_reason"].is_null());
    assert!(wl_json["init_mode"].is_null());
}
