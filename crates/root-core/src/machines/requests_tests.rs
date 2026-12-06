use super::*;
use serde_json::{json, Value};

pub(crate) fn good_heartbeat() -> Value {
    json!({
        "facts": {
            "os": "linux",
            "arch": "aarch64",
            "cpu_cores": 20,
            "ram_total_mb": 131072,
            "disk_total_gb": 3800,
            "free_ram_mb": 100000,
            "free_disk_gb": 3000,
            "gpu": [{"vendor": "nvidia", "model": "GB10", "memory_mb": 131072}],
            "capabilities": {"vm": true, "container": true, "gpu_in_vm": false, "gpu_in_container": true}
        },
        "workloads": [{
            "id": "wl-1",
            "name": "demo",
            "kind": "container",
            "state": "running",
            "cpu": 2,
            "ram_mb": 2048,
            "disk_gb": 20,
            "gpu_mode": "container",
            "address": null,
            "bundle_version": "1.0.0"
        }],
        "bundle_version": "1.0.0"
    })
}

fn parse_beat(value: &Value) -> Result<HeartbeatRequest, InputError> {
    HeartbeatRequest::parse(&serde_json::to_vec(value).unwrap())
}

#[test]
fn enroll_accepts_good_and_rejects_bad_bodies() {
    let token = "a".repeat(43);
    let ok = EnrollRequest::parse(&serde_json::to_vec(&json!({"enrollment_token": token, "name": "mac-mini"})).unwrap()).unwrap();
    assert_eq!(ok.name, "mac-mini");

    let bad_values = [
        json!({"enrollment_token": "short", "name": "ok"}),
        json!({"enrollment_token": token, "name": "Bad Name"}),
        json!({"enrollment_token": token, "name": "ok", "extra": 1}),
        json!({"enrollment_token": token}),
        json!({"name": "ok"}),
        json!({"enrollment_token": 12345678901234567_i64, "name": "ok"}),
        json!({"enrollment_token": token, "name": ["a"]}),
        json!({"enrollment_token": "a".repeat(257), "name": "ok"}),
        json!([1, 2, 3]),
    ];
    for bad in bad_values {
        assert!(EnrollRequest::parse(&serde_json::to_vec(&bad).unwrap()).is_err(), "{bad}");
    }
    for raw in ["", "{", "null", "[]", "\"text\""] {
        assert!(EnrollRequest::parse(raw.as_bytes()).is_err(), "{raw}");
    }
}

#[test]
fn create_enrollment_checks_optional_ipv4() {
    let ok = CreateEnrollmentRequest::parse(br#"{"name":"mini","ip":"192.168.1.10"}"#).unwrap();
    assert_eq!(ok.expected_ip.as_deref(), Some("192.168.1.10"));
    assert!(CreateEnrollmentRequest::parse(br#"{"name":"mini"}"#).unwrap().expected_ip.is_none());
    assert!(CreateEnrollmentRequest::parse(br#"{"name":"mini","ip":"999.1.1.1"}"#).is_err());
}

#[test]
fn gpu_info_supports_snake_case_and_legacy_camel_case_memory_mb() {
    let legacy: GpuInfo = serde_json::from_str(
        r#"{"vendor":"nvidia","model":"RTX 5090","memoryMb":32607,"computeCapability":"12.0","driverVersion":"580.178","maxClockMhz":3090,"usesSystemMemory":false}"#,
    )
    .expect("legacy camelCase");
    assert_eq!(legacy.memory_mb, Some(32607));
    assert_eq!(legacy.compute_capability.as_deref(), Some("12.0"));
    assert_eq!(legacy.driver_version.as_deref(), Some("580.178"));
    assert_eq!(legacy.max_clock_mhz, Some(3090));
    assert_eq!(legacy.uses_system_memory, Some(false));

    let snake_str = serde_json::to_string(&legacy).expect("serializes");
    assert!(snake_str.contains("\"memory_mb\":32607"));
    let roundtrip: GpuInfo = serde_json::from_str(&snake_str).expect("snake_case");
    assert_eq!(roundtrip, legacy);
}

#[test]
fn heartbeat_accepts_good_body_and_stopped_reasons() {
    let beat = parse_beat(&good_heartbeat()).unwrap();
    assert_eq!(beat.facts.arch, "aarch64");
    assert_eq!(beat.workloads.len(), 1);
    assert_eq!(beat.workloads[0].address, None);
    assert_eq!(beat.facts.gpu[0].memory_mb, Some(131072));

    let mut stopped = good_heartbeat();
    stopped["workloads"][0]["state"] = json!("stopped");
    stopped["workloads"][0]["stopped_reason"] =
        json!({"exit_code": 255, "log_tail": "Exiting PID 1...\nstatus 255"});
    stopped["workloads"][0]["init_mode"] = json!("plain");
    let wl = &parse_beat(&stopped).unwrap().workloads[0];
    assert_eq!(
        wl.stopped_reason,
        Some(StoppedReasonReport::new(Some(255), "Exiting PID 1...\nstatus 255"))
    );
    assert_eq!(wl.init_mode.as_deref(), Some("plain"));

    let mut running_with_reason = good_heartbeat();
    running_with_reason["workloads"][0]["stopped_reason"] =
        json!({"exit_code": 1, "log_tail": "old news"});
    assert_eq!(parse_beat(&running_with_reason).unwrap().workloads[0].stopped_reason, None);
}

#[test]
fn stopped_reason_cleans_hostile_text_and_rejects_broken_fields() {
    let mut body = good_heartbeat();
    body["workloads"][0]["state"] = json!("stopped");
    let hostile = format!(
        "\x1b[31m<img src=x onerror=alert(1)>\x1b]0;t\x07\x00\n{}\n{}",
        (1..=40).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n"),
        "é".repeat(5000)
    );
    body["workloads"][0]["stopped_reason"] = json!({"exit_code": 1, "log_tail": hostile});
    let tail = parse_beat(&body).unwrap().workloads[0]
        .stopped_reason
        .clone()
        .unwrap()
        .log_tail;
    assert!(tail.len() <= 2048);
    assert!(!tail.contains('\x1b') && !tail.contains('\x00') && !tail.contains('\x07'));
    assert!(tail.split('\n').count() <= 12);

    let broken_reasons = [
        json!({"exit_code": 1, "log_tail": "x", "more": 1}),
        json!({"exit_code": 1, "log_tail": 5}),
        json!({"exit_code": "1", "log_tail": "x"}),
        json!({"exit_code": 99999, "log_tail": "x"}),
        json!({"exit_code": 1, "log_tail": "x".repeat(20_001)}),
        json!("boom"),
    ];
    for reason in broken_reasons {
        let mut b = good_heartbeat();
        b["workloads"][0]["state"] = json!("stopped");
        b["workloads"][0]["stopped_reason"] = reason.clone();
        assert!(parse_beat(&b).is_err(), "{reason}");
    }
}

#[test]
fn host_problems_and_broken_heartbeats_checked() {
    assert_eq!(parse_beat(&good_heartbeat()).unwrap().facts.problems, vec![]);
    let mut with_prob = good_heartbeat();
    with_prob["facts"]["problems"] =
        json!([{"code": "bridge_blocked_by_firewall", "message": "VMs get no IPv4", "fix": "Run setup"}]);
    assert_eq!(
        parse_beat(&with_prob).unwrap().facts.problems,
        vec![HostProblem::new("bridge_blocked_by_firewall", "VMs get no IPv4", "Run setup")]
    );

    let bad_problems = [
        json!([{"code": "Bad Code", "message": "m", "fix": "f"}]),
        json!([{"code": "ok", "message": "", "fix": "f"}]),
        json!([{"code": "ok", "message": "m"}]),
        json!([{"code": "ok", "message": "m", "fix": "f", "extra": 1}]),
        json!([{"code": "ok", "message": "x".repeat(301), "fix": "f"}]),
        json!([{"code": "ok", "message": "m", "fix": "x".repeat(501)}]),
        json!("text"),
    ];
    for bad in bad_problems {
        let mut b = good_heartbeat();
        b["facts"]["problems"] = bad.clone();
        assert!(parse_beat(&b).is_err(), "{bad}");
    }

    let mut bad_os = good_heartbeat();
    bad_os["facts"]["os"] = json!("plan9");
    assert!(parse_beat(&bad_os).is_err());

    let mut bad_ver = good_heartbeat();
    bad_ver["bundle_version"] = json!("latest");
    assert!(parse_beat(&bad_ver).is_err());
}

#[test]
fn operator_create_and_confirm_requests_read_strictly() {
    let base = json!({"name": "demo", "kind": "vm", "cpu": 2, "ram_mb": 2048, "disk_gb": 20});
    let req = CreateWorkloadOperatorRequest::parse(&serde_json::to_vec(&base).unwrap()).unwrap();
    assert_eq!(req.gpu_mode, "none");
    assert_eq!(req.bundle, "blank");

    let mut openclaw = base.clone();
    openclaw["bundle"] = json!("openclaw");
    openclaw["machine"] = json!("dgx-spark");
    let parsed = CreateWorkloadOperatorRequest::parse(&serde_json::to_vec(&openclaw).unwrap()).unwrap();
    assert_eq!(parsed.bundle, "openclaw");
    assert_eq!(parsed.machine.as_deref(), Some("dgx-spark"));

    for patch in [
        json!({"name": "Bad Name"}),
        json!({"kind": "metal"}),
        json!({"cpu": 0}),
        json!({"ram_mb": 100}),
        json!({"disk_gb": 0}),
        json!({"machine": "../x"}),
        json!({"image": "--privileged"}),
        json!({"bundle": "nope"}),
        json!({"bundle": "Blank"}),
        json!({"gpu_mode": "all"}),
    ] {
        let mut merged = base.clone();
        for (k, v) in patch.as_object().unwrap() {
            merged[k] = v.clone();
        }
        assert!(
            CreateWorkloadOperatorRequest::parse(&serde_json::to_vec(&merged).unwrap()).is_err(),
            "{merged}"
        );
    }

    assert!(ConfirmRequest::parse(br#"{"confirm":true}"#).is_ok());
    for bad in [
        r#"{"confirm":false}"#,
        "{}",
        r#"{"confirm":"yes"}"#,
        r#"{"confirm":1}"#,
        r#"{"confirm":true,"x":1}"#,
    ] {
        assert!(ConfirmRequest::parse(bad.as_bytes()).is_err(), "{bad}");
    }
}
