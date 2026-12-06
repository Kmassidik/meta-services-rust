use super::*;
use crate::images::HelperCreateBody;
use crate::machines::{
    Capabilities, CreateWorkloadOperatorRequest, HeartbeatRequest, Placement, PlacementMachine,
    PlacementWish, StoppedReasonReport,
};
use serde_json::{json, Value};

fn card(memory_mb: Option<i64>) -> GpuInfo {
    GpuInfo::new("nvidia", "RTX", memory_mb)
}

#[test]
fn total_gb_and_booking_refusals() {
    assert_eq!(GpuBooking::total_gb(&[card(Some(32607))]), Some(31));
    assert_eq!(GpuBooking::total_gb(&[card(Some(32768))]), Some(32));
    assert_eq!(GpuBooking::total_gb(&[card(Some(1023))]), Some(0));
    assert_eq!(GpuBooking::total_gb(&[]), None);
    assert_eq!(GpuBooking::total_gb(&[card(None)]), None);
    assert_eq!(GpuBooking::total_gb(&[card(Some(0))]), None);
    assert_eq!(
        GpuBooking::total_gb(&[card(Some(24576)), card(Some(81920))]),
        Some(24)
    );

    assert_eq!(GpuBooking::refusal(&GpuRoom::new(true, Some(32), 0), 32), None);
    assert_eq!(GpuBooking::refusal(&GpuRoom::new(true, Some(32), 28), 4), None);

    let over = GpuBooking::refusal(&GpuRoom::new(true, Some(32), 28), 5).unwrap();
    assert_eq!(over.code, "gpu_memory_not_available");
    assert_eq!(over.free_gb, Some(4));
    assert_eq!(
        over.message,
        "Only 4 GB of the card's 32 GB is still free to book."
    );

    let full = GpuBooking::refusal(&GpuRoom::new(true, Some(8), 12), 1).unwrap();
    assert_eq!(full.free_gb, Some(0));
    assert_eq!(
        GpuBooking::summary(Some(8), 12),
        Some(GpuBookingSummary {
            total_gb: 8,
            booked_gb: 12,
            free_gb: 0
        })
    );

    let unknown = GpuBooking::refusal(&GpuRoom::new(true, None, 0), 1).unwrap();
    assert_eq!(unknown.code, "gpu_memory_unknown");
    assert_eq!(unknown.free_gb, None);

    let old = GpuBooking::refusal(&GpuRoom::new(false, None, 0), 1).unwrap();
    assert_eq!(old.code, "helper_too_old");
    assert_eq!(GpuBooking::summary(None, 0), None);
}

#[test]
fn gpu_limit_request_watchdog_reason_and_placement() {
    let base = json!({
        "name": "demo", "kind": "container", "cpu": 2, "ram_mb": 2048, "disk_gb": 20, "gpu_mode": "container"
    });
    let mut with_4 = base.clone();
    with_4["gpu_memory_gb"] = json!(4);
    let req = CreateWorkloadOperatorRequest::parse(&serde_json::to_vec(&with_4).unwrap()).unwrap();
    assert_eq!(req.gpu_memory_gb, Some(4));
    assert_eq!(req.placed("dgx").gpu_memory_gb, Some(4));

    let body_with = HelperCreateBody::make("rc-1", &req, None, crate::images::ImageCatalog::entries());
    assert_eq!(body_with.get("gpu_memory_gb"), Some(&json!(4)));

    for bad in [json!(0), json!(-1), json!(1025), json!(4.5), json!("4"), json!(true)] {
        let mut b = base.clone();
        b["gpu_memory_gb"] = bad;
        assert!(CreateWorkloadOperatorRequest::parse(&serde_json::to_vec(&b).unwrap()).is_err());
    }
    let mut wrong_mode = base;
    wrong_mode["gpu_mode"] = json!("none");
    wrong_mode["gpu_memory_gb"] = json!(4);
    assert_eq!(
        CreateWorkloadOperatorRequest::parse(&serde_json::to_vec(&wrong_mode).unwrap())
            .unwrap_err()
            .message,
        "gpu_memory_gb can only be set when gpu_mode is container"
    );

    let beat_val: Value = json!({
        "facts": {
            "os": "linux", "arch": "x86_64", "cpu_cores": 8, "ram_total_mb": 65536, "disk_total_gb": 1000,
            "free_ram_mb": 60000, "free_disk_gb": 900,
            "gpu": [{"vendor": "nvidia", "model": "RTX", "memory_mb": 32607}],
            "capabilities": {"vm": false, "container": true, "gpu_in_vm": false, "gpu_in_container": true, "gpu_memory_limit": true}
        },
        "workloads": [{
            "id": "wl-1", "name": "demo", "kind": "container", "state": "stopped", "cpu": 2, "ram_mb": 2048, "disk_gb": 20, "gpu_mode": "container",
            "gpu_memory_gb": 4,
            "stopped_reason": {"code": "gpu_memory_over_limit", "message": "It used 5.5 GB; the limit is 4 GB.", "used_gb": 5.5, "limit_gb": 4}
        }]
    });
    let beat = HeartbeatRequest::parse(&serde_json::to_vec(&beat_val).unwrap()).unwrap();
    assert!(beat.facts.capabilities.gpu_memory_limit);
    assert_eq!(beat.workloads[0].gpu_memory_gb, Some(4));
    assert_eq!(
        beat.workloads[0].stopped_reason,
        Some(StoppedReasonReport::with_watchdog(
            None,
            "",
            Some("gpu_memory_over_limit".into()),
            Some("It used 5.5 GB; the limit is 4 GB.".into()),
            Some(5.5),
            Some(4.0),
        ))
    );

    let old_saved: StoppedReasonReport =
        serde_json::from_str(r#"{"exitCode":255,"logTail":"x"}"#).unwrap();
    assert_eq!(old_saved, StoppedReasonReport::new(Some(255), "x"));

    let caps = Capabilities::basic(false, true, false, true);
    let mut m_full = PlacementMachine::new("big", true, Some(caps.clone()), 99999, 500);
    m_full.gpu_room = GpuRoom::new(true, Some(8), 8);
    let mut m_open = PlacementMachine::new("small", true, Some(caps.clone()), 4096, 500);
    m_open.gpu_room = GpuRoom::new(true, Some(8), 2);
    let mut m_old = PlacementMachine::new("a", true, Some(caps), 8192, 500);
    m_old.gpu_room = GpuRoom::new(false, Some(8), 0);

    let mut wish = PlacementWish::new("container", "container", 1024, 10, None);
    wish.gpu_memory_gb = Some(4);
    assert_eq!(Placement::choose(&[m_full.clone(), m_open], &wish).unwrap(), "small");
    assert_eq!(
        Placement::choose(&[m_full, m_old], &wish)
            .unwrap_err()
            .as_gpu_booking()
            .unwrap()
            .code,
        "helper_too_old"
    );
}
