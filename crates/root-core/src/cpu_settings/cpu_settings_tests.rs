use super::*;
use crate::images::{HelperCreateBody, ImageCatalog};
use crate::installs::MachineSettings;
use crate::machines::{
    Capabilities, CreateWorkloadOperatorRequest, HeartbeatRequest, Placement, PlacementMachine,
    PlacementWish,
};
use serde_json::{json, Value};

fn parse_create(kind: &str, change: impl FnOnce(&mut Value)) -> Result<CreateWorkloadOperatorRequest, InputError> {
    let mut body = json!({"name": "demo", "kind": kind, "cpu": 4, "ram_mb": 2048, "disk_gb": 20});
    change(&mut body);
    CreateWorkloadOperatorRequest::parse(&serde_json::to_vec(&body).unwrap())
}

#[test]
fn vm_and_container_cpu_settings_parsed_and_normalized() {
    let req = parse_create("vm", |b| {
        b["cpu_sockets"] = json!(2);
        b["cpu_type"] = json!("EPYC-Genoa");
        b["cpu_flags"] = json!({"nested-virt": "on", "aes": "off"});
    })
    .unwrap();
    assert_eq!(req.cpu_sockets, Some(2));
    assert_eq!(req.cpu_type.as_deref(), Some("EPYC-Genoa"));
    assert_eq!(
        CpuSettings::flags_text(req.cpu_flags.as_ref().unwrap()),
        "aes off, nested-virt on"
    );

    let defaults = parse_create("vm", |b| {
        b["cpu_sockets"] = json!(1);
        b["cpu_type"] = json!("host");
    })
    .unwrap();
    assert_eq!(defaults.cpu_sockets, None);
    assert_eq!(defaults.cpu_type, None);
    assert_eq!(defaults, parse_create("vm", |_| {}).unwrap());

    let cont = parse_create("container", |b| b["cpu_limit_percent"] = json!(150)).unwrap();
    assert_eq!(cont.cpu_limit_percent, Some(150));
    assert_eq!(
        parse_create("container", |b| b["cpu_limit_percent"] = json!(401))
            .unwrap_err()
            .message,
        "cpu_limit_percent can be at most cpu x 100"
    );
    assert_eq!(
        parse_create("vm", |b| {
            b["cpu"] = json!(6);
            b["cpu_sockets"] = json!(4);
        })
        .unwrap_err()
        .message,
        "cpu must be a multiple of cpu_sockets"
    );
    assert_eq!(
        parse_create("vm", |b| b["cpu_flags"] = json!({}))
            .unwrap_err()
            .message,
        "cpu_flags must name at least one flag"
    );
    assert_eq!(
        parse_create("vm", |b| b["cpu_flags"] = json!({"md-clear": "on"}))
            .unwrap_err()
            .message,
        "unknown field cpu_flags/md-clear"
    );
}

#[test]
fn wrong_kind_and_helper_create_body_keys() {
    assert_eq!(
        parse_create("container", |b| b["cpu_sockets"] = json!(1))
            .unwrap_err()
            .message,
        "cpu_sockets can only be set when kind is vm"
    );
    assert_eq!(
        parse_create("vm", |b| b["cpu_limit_percent"] = json!(150))
            .unwrap_err()
            .message,
        "cpu_limit_percent can only be set when kind is container"
    );

    let default_req = parse_create("vm", |b| {
        b["cpu_sockets"] = json!(1);
        b["cpu_type"] = json!("host");
    })
    .unwrap();
    let default_body = HelperCreateBody::make("rc-1", &default_req, None, ImageCatalog::entries());
    assert!(!default_body.contains_key("cpu_sockets"));
    assert!(!default_body.contains_key("cpu_type"));
}

#[test]
fn helper_offers_saved_capabilities_and_placement() {
    let beat_json = json!({
        "facts": {
            "os": "linux", "arch": "x86_64", "cpu_cores": 16, "ram_total_mb": 65536, "disk_total_gb": 1000,
            "free_ram_mb": 60000, "free_disk_gb": 900, "gpu": [],
            "capabilities": {
                "vm": true, "container": true, "gpu_in_vm": false, "gpu_in_container": false,
                "cpu_models": ["host", "EPYC-Genoa"], "cpu_topology": true, "cpu_flags": ["nested-virt", "aes"], "cpu_limit": true
            }
        },
        "workloads": []
    });
    let full_caps = HeartbeatRequest::parse(&serde_json::to_vec(&beat_json).unwrap())
        .unwrap()
        .facts
        .capabilities;
    assert_eq!(full_caps.cpu_models, vec!["host", "EPYC-Genoa"]);
    assert!(full_caps.cpu_topology);
    assert!(full_caps.cpu_limit);

    let masked = MachineSettings {
        allow_gpu: false,
        ..Default::default()
    }
    .limiting(Some(&full_caps))
    .unwrap();
    assert_eq!(masked.cpu_models, vec!["host", "EPYC-Genoa"]);

    let old_caps: Capabilities = serde_json::from_str(
        r#"{"vm":true,"container":true,"gpuInVm":false,"gpuInContainer":true,"gpuMemoryLimit":true}"#,
    )
    .unwrap();
    assert_eq!(old_caps.cpu_models, vec!["host"]);
    assert!(!old_caps.cpu_topology);

    let big_old = PlacementMachine::new("big", true, Some(old_caps), 99999, 500);
    let small_full = PlacementMachine::new("small", true, Some(full_caps), 4096, 500);

    let mut wish_sockets = PlacementWish::new("vm", "none", 1024, 10, None);
    wish_sockets.cpu_sockets = Some(2);
    assert_eq!(
        Placement::choose(&[big_old.clone(), small_full], &wish_sockets).unwrap(),
        "small"
    );
    assert_eq!(
        Placement::choose(&[big_old], &wish_sockets)
            .unwrap_err()
            .message(),
        "This machine cannot give a VM more than one socket. Update its helper, or pick 1 socket."
    );
}
