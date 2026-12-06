use super::tests::good_heartbeat;
use super::*;
use crate::machines::hardware::{CoreType, Disk};
use crate::machines::sandbox_facts::{SandboxBooking, SandboxEngine, SandboxTemplate};
use serde_json::{json, Value};

fn beat_facts(change: impl FnOnce(&mut Value)) -> Result<FactsReport, InputError> {
    let mut body = good_heartbeat();
    change(&mut body["facts"]);
    Ok(HeartbeatRequest::parse(&serde_json::to_vec(&body).unwrap())?.facts)
}

#[test]
fn cpu_model_cleaned_and_capped() {
    assert_eq!(
        beat_facts(|f| f["cpu_model"] = json!("AMD Ryzen 9 5950X 16-Core Processor"))
            .unwrap()
            .cpu_model
            .as_deref(),
        Some("AMD Ryzen 9 5950X 16-Core Processor")
    );
    assert_eq!(beat_facts(|_| {}).unwrap().cpu_model, None);
    assert_eq!(beat_facts(|f| f["cpu_model"] = Value::Null).unwrap().cpu_model, None);
    assert_eq!(
        beat_facts(|f| f["cpu_model"] = json!("  Intel(R)\tXeon(R)\x00  CPU \x1b[31m E5-2680   v4\n"))
            .unwrap()
            .cpu_model
            .as_deref(),
        Some("Intel(R) Xeon(R) CPU [31m E5-2680 v4")
    );
    assert_eq!(
        beat_facts(|f| f["cpu_model"] = json!("x".repeat(300)))
            .unwrap()
            .cpu_model
            .unwrap()
            .chars()
            .count(),
        120
    );
    for bad in [json!(5), json!(true), json!(["a"]), json!("z".repeat(5000))] {
        assert!(beat_facts(|f| f["cpu_model"] = bad.clone()).is_err(), "{bad}");
    }
}

#[test]
fn hardware_and_gpu_details_parsed_and_cleaned() {
    let spark = json!({
        "system": "NVIDIA DGX Spark",
        "core_types": [{"name": "Cortex-X925", "cores": 10, "max_mhz": 4004}, {"name": "Cortex-A725", "cores": 10, "max_mhz": 2860}],
        "disks": [{"model": "ESL04TBTLCZ-27J2-TYN", "size_gb": 4096, "kind": "nvme"}]
    });
    assert_eq!(
        beat_facts(|f| f["hardware"] = spark).unwrap().hardware,
        Some(HardwareReport::new(
            Some("NVIDIA DGX Spark".into()),
            Some(vec![
                CoreType::new("Cortex-X925", 10, Some(4004)),
                CoreType::new("Cortex-A725", 10, Some(2860)),
            ]),
            Some(vec![Disk::new("ESL04TBTLCZ-27J2-TYN", 4096, "nvme")]),
        ))
    );
    assert_eq!(beat_facts(|f| f["hardware"] = json!({})).unwrap().hardware, None);
    assert_eq!(
        beat_facts(|f| {
            f["hardware"] = json!({
                "system": " \t ",
                "core_types": [{"name": "\x00", "cores": 4}, {"name": "Cortex-A72", "cores": 4}],
                "disks": [{"model": "  ", "size_gb": 32, "kind": "ssd"}]
            });
        })
        .unwrap()
        .hardware,
        Some(HardwareReport::new(
            None,
            Some(vec![CoreType::new("Cortex-A72", 4, None)]),
            None
        ))
    );

    for bad_hw in [
        json!({"serial": "ABC123"}),
        json!({"core_types": []}),
        json!({"disks": [{"model": "A", "size_gb": 1, "kind": "usb"}]}),
    ] {
        assert!(beat_facts(|f| f["hardware"] = bad_hw.clone()).is_err(), "{bad_hw}");
    }

    let gpu_facts = beat_facts(|f| {
        f["gpu"] = json!([{
            "vendor": "nvidia",
            "model": "NVIDIA GB10",
            "architecture": "Blackwell",
            "compute_capability": "12.1",
            "driver_version": "580.178.04",
            "max_clock_mhz": 3090,
            "uses_system_memory": true
        }]);
    })
    .unwrap();
    assert_eq!(gpu_facts.gpu[0].architecture.as_deref(), Some("Blackwell"));
    assert_eq!(gpu_facts.gpu[0].uses_system_memory, Some(true));
}

#[test]
fn engine_agent_build_and_sandbox_facts_validated() {
    let good_build = "0f".repeat(32);
    let facts = beat_facts(|f| {
        f["agent_version"] = json!("0.2.0");
        f["agent_build"] = json!(good_build);
        f["engine"] = json!({"name": "incus", "version": null, "ready": true});
    })
    .unwrap();
    assert_eq!(facts.agent_version.as_deref(), Some("0.2.0"));
    assert_eq!(facts.agent_build.as_deref(), Some(good_build.as_str()));
    assert_eq!(facts.engine, Some(EngineReport::new("incus", None, true)));
    let encoded_engine = serde_json::to_value(facts.engine.unwrap()).unwrap();
    assert!(encoded_engine["version"].is_null());

    let sb_json = json!({
        "engine": {"name": "firecracker", "version": null},
        "max_running": 20, "running": 2, "paused": 1,
        "max_vcpu": 8, "max_ram_mb": 16384, "max_disk_mb": 102400,
        "booked": {"vcpu": 4, "ram_mb": 4096, "disk_mb": 20480},
        "templates": [{"id": "base", "build": "b1", "ready": true}],
        "changes": 7
    });
    assert_eq!(
        beat_facts(|f| f["sandbox"] = sb_json.clone()).unwrap().sandbox,
        None,
        "dropped when capabilities.sandbox is false"
    );
    let with_sb = beat_facts(|f| {
        f["capabilities"]["sandbox"] = json!(true);
        f["sandbox"] = sb_json;
    })
    .unwrap()
    .sandbox
    .expect("sandbox present");
    assert_eq!(with_sb.engine, SandboxEngine::new("firecracker", None));
    assert_eq!(with_sb.booked, SandboxBooking::new(4, 4096, 20480));
    assert_eq!(with_sb.templates, vec![SandboxTemplate::new("base", "b1", true)]);
    let encoded_sb = serde_json::to_value(&with_sb).unwrap();
    assert!(encoded_sb["engine"]["version"].is_null());

    let mut bad_sb = serde_json::to_value(&with_sb).unwrap();
    bad_sb["engine"]["name"] = json!("qemu");
    assert!(beat_facts(|f| {
        f["capabilities"]["sandbox"] = json!(true);
        f["sandbox"] = bad_sb;
    })
    .is_err());

    let old_caps: Capabilities =
        serde_json::from_str(r#"{"vm":true,"container":false,"gpuInVm":false,"gpuInContainer":false}"#)
            .unwrap();
    assert!(!old_caps.sandbox);
}
