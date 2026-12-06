use super::*;

fn vm_only() -> Capabilities {
    Capabilities::basic(true, false, false, false)
}

fn everything() -> Capabilities {
    Capabilities::basic(true, true, false, true)
}

fn machine(id: &str, online: bool, caps: Option<Capabilities>, ram: i64, disk: i64) -> PlacementMachine {
    PlacementMachine::new(id, online, caps, ram, disk)
}

fn wish(kind: &str, gpu: &str, ram: i64, disk: i64, only: Option<&str>) -> PlacementWish {
    PlacementWish::new(kind, gpu, ram, disk, only.map(String::from))
}

#[test]
fn picks_machine_with_most_room_left_and_breaks_ties_deterministically() {
    let pool = [
        machine("small", true, Some(everything()), 4096, 100),
        machine("big", true, Some(everything()), 65536, 100),
        machine("mid", true, Some(everything()), 16384, 900),
    ];
    assert_eq!(Placement::choose(&pool, &wish("vm", "none", 1024, 10, None)).unwrap(), "big");
    assert_eq!(
        Placement::choose(&pool, &wish("vm", "none", 1024, 10, Some("mid"))).unwrap(),
        "mid"
    );

    let disk_tie = [
        machine("a", true, Some(everything()), 8192, 100),
        machine("b", true, Some(everything()), 8192, 500),
    ];
    assert_eq!(Placement::choose(&disk_tie, &wish("vm", "none", 1024, 10, None)).unwrap(), "b");

    let exact_tie = [
        machine("z-node", true, Some(everything()), 8192, 500),
        machine("a-node", true, Some(everything()), 8192, 500),
    ];
    assert_eq!(
        Placement::choose(&exact_tie, &wish("vm", "none", 1024, 10, None)).unwrap(),
        "a-node"
    );
}

#[test]
fn offline_missing_problem_and_max_vms_machines_are_refused() {
    let off = [machine("x", false, Some(everything()), 99999, 9999)];
    assert_eq!(
        Placement::choose(&off, &wish("vm", "none", 1024, 10, None))
            .unwrap_err()
            .code(),
        "no_machine_online"
    );
    assert_eq!(
        Placement::choose(&[], &wish("vm", "none", 1024, 10, None))
            .unwrap_err()
            .code(),
        "machine_not_found"
    );
    let one = [machine("a", true, Some(everything()), 9999, 99)];
    assert_eq!(
        Placement::choose(&one, &wish("vm", "none", 1024, 10, Some("nope")))
            .unwrap_err()
            .code(),
        "machine_not_found"
    );

    let mut broken = machine("broken", true, Some(everything()), 99999, 999);
    broken.has_problems = true;
    let ready = machine("ready", true, Some(everything()), 4096, 50);
    assert_eq!(
        Placement::choose(&[broken.clone(), ready], &wish("vm", "none", 1024, 10, None)).unwrap(),
        "ready"
    );
    assert_eq!(
        Placement::choose(&[broken.clone()], &wish("vm", "none", 1024, 10, None))
            .unwrap_err()
            .code(),
        "machine_needs_setup"
    );

    let mut full = machine("full", true, Some(everything()), 99999, 999);
    full.at_max_vms = true;
    let open = machine("open", true, Some(everything()), 4096, 50);
    assert_eq!(
        Placement::choose(&[full.clone(), open], &wish("vm", "none", 1024, 10, None)).unwrap(),
        "open"
    );
    assert_eq!(
        Placement::choose(&[full], &wish("vm", "none", 1024, 10, None))
            .unwrap_err()
            .code(),
        "machine_at_max_vms"
    );
}

#[test]
fn capabilities_and_plain_gpu_messages_decide() {
    let pool = [
        machine("mac", true, Some(vm_only()), 90000, 900),
        machine("dgx", true, Some(everything()), 8000, 900),
    ];
    assert_eq!(
        Placement::choose(&pool, &wish("container", "none", 1024, 10, None)).unwrap(),
        "dgx"
    );
    assert_eq!(
        Placement::choose(&pool, &wish("container", "container", 1024, 10, None)).unwrap(),
        "dgx"
    );
    for impossible in [
        wish("vm", "passthrough", 1024, 10, None),
        wish("vm", "container", 1024, 10, None),
        wish("container", "passthrough", 1024, 10, None),
    ] {
        assert_eq!(
            Placement::choose(&pool, &impossible).unwrap_err().code(),
            "missing_capability"
        );
    }
    assert!(Placement::choose(
        &[machine("new", true, None, 9999, 99)],
        &wish("vm", "none", 1024, 10, None)
    )
    .is_err());

    let no_toolkit = Capabilities::basic(false, true, false, false);
    let rtx = [machine("rtx", true, Some(no_toolkit), 90000, 900)];
    let err = Placement::choose(&rtx, &wish("container", "container", 1024, 10, None)).unwrap_err();
    assert_eq!(err.code(), "missing_capability");
    assert_eq!(err.message(), Placement::NO_GPU_CONTAINER_MESSAGE);
    assert!(err.message().contains("NVIDIA container toolkit"));

    let vm_err = Placement::choose(&rtx, &wish("vm", "passthrough", 1024, 10, None)).unwrap_err();
    assert_eq!(vm_err.message(), Placement::NO_GPU_VM_MESSAGE);
}

#[test]
fn refusals_carry_numbers_of_roomiest_machine() {
    let pool = [
        machine("a", true, Some(everything()), 4096, 50),
        machine("b", true, Some(everything()), 8192, 20),
    ];
    let ram_err = Placement::choose(&pool, &wish("vm", "none", 16384, 10, None)).unwrap_err();
    assert_eq!(
        ram_err.as_placement(),
        Some(&PlacementRefusal::new(
            "not_enough_room",
            "not enough RAM",
            "ram_mb",
            16384,
            8192
        ))
    );
    let disk_err = Placement::choose(&pool, &wish("vm", "none", 2048, 60, None)).unwrap_err();
    assert_eq!(disk_err.as_placement().unwrap().resource, "disk_gb");
    assert_eq!(disk_err.as_placement().unwrap().needed, 60);

    assert!(Placement::choose(&pool, &wish("vm", "none", 8192, 20, None)).is_ok());
}
