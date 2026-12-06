use super::*;
use serde_json::{json, Value};

fn hostile_strings() -> Vec<String> {
    vec![
        "'; DROP TABLE machines;--".into(),
        "<script>alert(1)</script>".into(),
        "$(reboot)".into(),
        "`id`".into(),
        "../../etc/passwd".into(),
        "line\nbreak".into(),
        "nul\0byte".into(),
        "x".repeat(1000),
        "{@html x}".into(),
        "--privileged".into(),
        "a b".into(),
        "; reboot".into(),
        "%s%n".into(),
        "Ünïcode".into(),
        "".into(),
        " ".into(),
    ]
}

fn parse_patch(val: Value) -> Result<MachineSettingsPatch, InputError> {
    MachineSettingsPatch::parse(&serde_json::to_vec(&val).unwrap())
}

fn applied(val: Value, current: &MachineSettings) -> Result<MachineSettings, InputError> {
    parse_patch(val)?.applying(current)
}

#[test]
fn allowed_fields_change_only_themselves_and_null_clears_optional_fields() {
    let start = MachineSettings {
        profile: "gpu-box".into(),
        notes: "keep".into(),
        public_chat: true,
        ..Default::default()
    };
    let next = applied(
        json!({
            "labels": ["office", "gpu"],
            "notes": "under the desk",
            "allow_gpu": false,
            "ram_reserve_mb": 4096,
            "disk_reserve_gb": 30,
            "ram_allowance_mb": 65536,
            "disk_allowance_gb": 900,
            "vm_max_running": 6,
            "vm_cpu": 4,
            "vm_ram_mb": 8192,
            "vm_disk_gb": 60,
            "vm_image": "images:ubuntu/24.04",
            "subdomain": "dgx1",
            "ai_model": "anthropic/claude-sonnet-5"
        }),
        &start,
    )
    .unwrap();
    assert_eq!(next.labels, vec!["office", "gpu"]);
    assert_eq!(next.notes, "under the desk");
    assert!(!next.allow_gpu);
    assert_eq!(next.profile, "gpu-box");
    assert!(next.public_chat);

    let cleared = applied(
        json!({"vm_cpu": 8, "vm_image": null, "ai_model": null, "ram_reserve_mb": null}),
        &next,
    )
    .unwrap();
    assert_eq!(cleared.vm_cpu, Some(8));
    assert_eq!(cleared.vm_image, None);
    assert_eq!(cleared.ai_model, None);
    assert_eq!(cleared.ram_reserve_mb, None);
    assert_eq!(cleared.subdomain.as_deref(), Some("dgx1"));
}

#[test]
fn name_and_changed_list_and_disallowed_fields() {
    let p = parse_patch(json!({"name": "mac-studio", "notes": "x"})).unwrap();
    assert_eq!(p.name.as_deref(), Some("mac-studio"));
    assert_eq!(p.changed, vec!["name", "notes"]);
    assert_eq!(parse_patch(json!({"notes": "x"})).unwrap().name, None);

    for key in [
        "profile",
        "public_chat",
        "id",
        "bundle_version",
        "ip",
        "box",
        "agent_port",
        "agent_version",
        "token",
        "command",
        "path",
        "settings",
        "__proto__",
    ] {
        assert!(parse_patch(json!({ key: "x" })).is_err(), "{key}");
    }
    assert!(parse_patch(json!({})).is_err());
    for raw in ["", "{", "null", "[]", "\"text\"", "1"] {
        assert!(MachineSettingsPatch::parse(raw.as_bytes()).is_err(), "{raw}");
    }
    for key in ["name", "labels", "notes", "allow_gpu"] {
        assert!(parse_patch(json!({ key: null })).is_err(), "{key}");
    }
}

#[test]
fn hostile_text_wrong_types_ranges_and_reserves_checked() {
    let hostile = hostile_strings();
    for key in ["subdomain", "vm_image", "ai_model"] {
        for text in &hostile {
            assert!(parse_patch(json!({ key: text })).is_err(), "{key}: {text}");
        }
    }
    for text in &hostile {
        if !["a b", "Ünïcode", "--privileged"].contains(&text.as_str()) {
            assert!(parse_patch(json!({"name": text})).is_err(), "name: {text}");
        }
        assert!(parse_patch(json!({"labels": [text]})).is_err(), "label: {text}");
    }
    for value in [
        json!("12"),
        json!(true),
        json!(1.5),
        json!([1]),
        json!(-1),
        json!(99_999_999_999_999_999_i64),
    ] {
        assert!(parse_patch(json!({"ram_reserve_mb": value})).is_err());
    }

    let start = MachineSettings {
        disk_reserve_gb: Some(100),
        ram_allowance_mb: Some(8192),
        ..Default::default()
    };
    assert!(applied(json!({"ram_reserve_mb": 8192}), &start).is_err());
    assert!(applied(json!({"disk_allowance_gb": 100}), &start).is_err());
    assert_eq!(
        applied(json!({"ram_reserve_mb": 4096}), &start).unwrap().ram_reserve_mb,
        Some(4096)
    );

    assert_eq!(
        applied(json!({"ssh_jump": "you@203.0.113.7"}), &MachineSettings::default())
            .unwrap()
            .ssh_jump
            .as_deref(),
        Some("you@203.0.113.7")
    );
    assert_eq!(
        applied(
            json!({"ssh_jump": null}),
            &MachineSettings {
                ssh_jump: Some("you@h".into()),
                ..Default::default()
            }
        )
        .unwrap()
        .ssh_jump,
        None
    );
}
