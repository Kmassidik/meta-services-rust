use super::*;
use sha2::{Digest, Sha256};

fn signer(key: &str) -> impl Fn(&str) -> String + '_ {
    move |text: &str| {
        let mut hasher = Sha256::new();
        hasher.update(format!("{key}|{text}").as_bytes());
        hex::encode(hasher.finalize())
    }
}

fn sample_mcp() -> VmOriginInput {
    VmOriginInput {
        kind: VmOriginKind::Mcp,
        actor: "mcp:Ayu".to_string(),
        person_id: Some("mp-1".to_string()),
        person_name: Some("Ayu".to_string()),
        token_id: Some("mt-1".to_string()),
        token_prefix: Some("AbCdEfGh".to_string()),
        client_name: Some("claude-code".to_string()),
        client_version: Some("2.0.1".to_string()),
        source_ip: Some("203.0.113.9".to_string()),
        request_id: Some("mr-1".to_string()),
    }
}

fn make_record(
    input: &VmOriginInput,
    created_at: Option<i64>,
    backfilled: bool,
    key: &str,
) -> VmOriginRecord {
    let seal = VmOriginSeal::seal("mini", "vm-1", input, created_at, backfilled, signer(key));
    VmOriginRecord::new("mini", "vm-1", input.clone(), created_at, backfilled, seal)
}

#[test]
fn seal_is_16_hex_and_fingerprint_first_8() {
    let made = make_record(&sample_mcp(), Some(1_800_000_000), false, "k1");
    assert_eq!(made.seal.len(), 16);
    assert!(made.seal.chars().all(|c| "0123456789abcdef".contains(c)));
    assert_eq!(VmOriginSeal::fingerprint(&made.seal), &made.seal[..8]);
    assert_eq!(VmOriginSeal::fingerprint(&made.seal).len(), 8);
}

#[test]
fn untouched_record_is_intact_and_deterministic() {
    let mcp = sample_mcp();
    let rec = make_record(&mcp, Some(1_800_000_000), false, "k1");
    assert!(VmOriginSeal::is_intact(&rec, signer("k1")));
    assert_eq!(rec.seal, make_record(&mcp, Some(1_800_000_000), false, "k1").seal);
}

#[test]
fn another_key_does_not_verify() {
    let rec = make_record(&sample_mcp(), Some(1_800_000_000), false, "other");
    assert!(!VmOriginSeal::is_intact(&rec, signer("k1")));
}

#[test]
fn changing_any_sealed_field_breaks_seal() {
    let mcp = sample_mcp();
    let honest = make_record(&mcp, Some(1_800_000_000), false, "k1");

    let mut kind_changed = mcp.clone();
    kind_changed.kind = VmOriginKind::Panel;
    let mut actor_changed = mcp.clone();
    actor_changed.actor = "mcp:Budi".to_string();
    let mut person_changed = mcp.clone();
    person_changed.person_name = Some("Budi".to_string());
    let mut ip_changed = mcp.clone();
    ip_changed.source_ip = Some("198.51.100.1".to_string());

    let changes = [
        VmOriginRecord::new("other", "vm-1", mcp.clone(), honest.created_at, false, &honest.seal),
        VmOriginRecord::new("mini", "vm-2", mcp.clone(), honest.created_at, false, &honest.seal),
        VmOriginRecord::new("mini", "vm-1", kind_changed, honest.created_at, false, &honest.seal),
        VmOriginRecord::new("mini", "vm-1", actor_changed, honest.created_at, false, &honest.seal),
        VmOriginRecord::new("mini", "vm-1", person_changed, honest.created_at, false, &honest.seal),
        VmOriginRecord::new("mini", "vm-1", ip_changed, honest.created_at, false, &honest.seal),
        VmOriginRecord::new("mini", "vm-1", mcp.clone(), Some(1_800_000_001), false, &honest.seal),
        VmOriginRecord::new("mini", "vm-1", mcp.clone(), None, false, &honest.seal),
        VmOriginRecord::new("mini", "vm-1", mcp.clone(), honest.created_at, true, &honest.seal),
    ];

    for (idx, changed) in changes.iter().enumerate() {
        assert!(!VmOriginSeal::is_intact(changed, signer("k1")), "change {idx}");
    }
}

#[test]
fn deletion_notes_are_not_part_of_seal() {
    let mcp = sample_mcp();
    let mut deleted = make_record(&mcp, Some(1_800_000_000), false, "k1");
    deleted.deleted_at = Some(1_800_000_500);
    deleted.deleted_by = Some("mcp:Ayu".to_string());
    assert!(VmOriginSeal::is_intact(&deleted, signer("k1")));
}

#[test]
fn fields_cannot_run_into_each_other_and_utf8_byte_len_used() {
    let mut one = VmOriginInput::new(VmOriginKind::Mcp, "mcp:ab");
    one.person_name = Some("c".to_string());
    let mut two = VmOriginInput::new(VmOriginKind::Mcp, "mcp:a");
    two.person_name = Some("bc".to_string());
    assert_ne!(
        make_record(&one, Some(1), false, "k1").seal,
        make_record(&two, Some(1), false, "k1").seal
    );

    let mut empty_client = VmOriginInput::new(VmOriginKind::Mcp, "x");
    empty_client.client_name = Some(String::new());
    let nil_client = VmOriginInput::new(VmOriginKind::Mcp, "x");
    assert_ne!(
        make_record(&empty_client, Some(1), false, "k1").seal,
        make_record(&nil_client, Some(1), false, "k1").seal
    );

    let mut unicode_person = VmOriginInput::new(VmOriginKind::Mcp, "mcp:Café");
    unicode_person.person_name = Some("Café".to_string());
    let rec = make_record(&unicode_person, None, true, "k1");
    assert!(rec.canonical().contains("|9:mcp:Café|-|5:Café|"));
}

#[test]
fn backfilled_record_has_no_time_and_own_label_and_verifies() {
    let old = make_record(&VmOriginInput::new(VmOriginKind::Panel, "admin"), None, true, "k1");
    assert!(VmOriginSeal::is_intact(&old, signer("k1")));
    let short = VmCreatedBy::from_record(&old, true);
    assert_eq!(short.label, "admin (recorded afterwards)");
    assert_eq!(short.kind, "panel");
    assert_eq!(short.fingerprint, Some(VmOriginSeal::fingerprint(&old.seal)));
}

#[test]
fn labels_and_client_text() {
    let mcp = sample_mcp();
    let rec_mcp = make_record(&mcp, Some(1_800_000_000), false, "k1");
    assert_eq!(VmCreatedBy::from_record(&rec_mcp, true).label, "Ayu (MCP)");

    let panel_in = VmOriginInput::panel("kurnia", Some("127.0.0.1".to_string()));
    let rec_panel = make_record(&panel_in, Some(1_800_000_000), false, "k1");
    assert_eq!(VmCreatedBy::from_record(&rec_panel, true).label, "panel (kurnia)");

    assert_eq!(VmCreatedBy::unknown().label, "unknown origin");
    assert_eq!(VmCreatedBy::unknown().fingerprint, None);
    assert!(!VmCreatedBy::from_record(&rec_mcp, false).intact);

    assert_eq!(VmCreatedBy::client_text(&mcp), Some("claude-code 2.0.1".to_string()));
    let mut name_only = VmOriginInput::new(VmOriginKind::Mcp, "a");
    name_only.client_name = Some("cursor".to_string());
    assert_eq!(VmCreatedBy::client_text(&name_only), Some("cursor".to_string()));
    assert_eq!(VmCreatedBy::client_text(&VmOriginInput::panel("kurnia", None)), None);
}

#[test]
fn create_command_params_round_trip() {
    let mcp = sample_mcp();
    assert_eq!(VmOriginInput::from_params(&mcp.to_params()), Some(mcp));
    let panel = VmOriginInput::panel("kurnia", Some("127.0.0.1".to_string()));
    assert_eq!(VmOriginInput::from_params(&panel.to_params()), Some(panel));

    assert_eq!(
        VmOriginInput::from_params(&HashMap::from([("name".into(), "x".into())])),
        None
    );
    assert_eq!(
        VmOriginInput::from_params(&HashMap::from([
            ("origin_kind".into(), "bogus".into()),
            ("origin_actor".into(), "a".into()),
        ])),
        None
    );
    assert_eq!(
        VmOriginInput::from_params(&HashMap::from([("origin_kind".into(), "mcp".into())])),
        None
    );
}

#[test]
fn client_text_is_cleaned_and_cut() {
    assert_eq!(
        VmOriginInput::clean_client_text(Some("claude-code")),
        Some("claude-code".to_string())
    );
    assert_eq!(
        VmOriginInput::clean_client_text(Some("a\nb\x07c")),
        Some("abc".to_string())
    );
    assert_eq!(
        VmOriginInput::clean_client_text(Some(&"x".repeat(200))).map(|s| s.chars().count()),
        Some(64)
    );
    assert_eq!(VmOriginInput::clean_client_text(Some("  ")), None);
    assert_eq!(VmOriginInput::clean_client_text(Some("\n\t")), None);
    assert_eq!(VmOriginInput::clean_client_text(None), None);
}

#[test]
fn short_form_encodes_with_null_fingerprint_when_unknown() {
    let value = serde_json::to_value(VmCreatedBy::unknown()).expect("serializes");
    let obj = value.as_object().expect("json object");
    assert_eq!(obj.get("kind").and_then(|v| v.as_str()), Some("unknown"));
    assert!(obj.get("fingerprint").is_some_and(|v| v.is_null()));
    assert_eq!(obj.get("intact").and_then(|v| v.as_bool()), Some(true));
}
