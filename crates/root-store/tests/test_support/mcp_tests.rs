//! Ported MCP store tests (`McpStoreTests.swift`) + partial unique index & edge cases.

use rusqlite::params;
use serde_json::{Map, Value};
use std::collections::BTreeSet;

use crate::mcp_store::{
    McpActivityStore, McpPeopleStore, McpQuotas, McpRequestKind, McpRequestState, McpRequestStore,
    McpScope, McpStoreError, McpTokenRules, McpTokenStore, McpUsage, McpWish, McpWorkloadStore,
    NewMcpRequest, NewMcpToken, NewMcpWorkload,
};
use crate::test_support::fixtures::open_root_mem;

const NOW: i64 = 1_800_000_000;

struct McpEnv {
    conn: std::sync::Arc<parking_lot::Mutex<rusqlite::Connection>>,
    people: McpPeopleStore,
    tokens: McpTokenStore,
    workloads: McpWorkloadStore,
    requests: McpRequestStore,
    activity: McpActivityStore,
}

fn setup_mcp() -> McpEnv {
    let conn = open_root_mem();
    let people = McpPeopleStore::from_conn(conn.clone());
    let tokens = McpTokenStore::from_conn(conn.clone());
    let workloads = McpWorkloadStore::from_conn(conn.clone());
    let requests = McpRequestStore::from_conn(conn.clone());
    let activity = McpActivityStore::from_conn(conn.clone());
    people
        .create(
            "mp-1",
            "Ayu",
            &McpScope::defaults(),
            McpQuotas::defaults(),
            NOW,
        )
        .expect("seed Ayu");
    McpEnv {
        conn,
        people,
        tokens,
        workloads,
        requests,
        activity,
    }
}

fn sample_token(id: &str, person: &str, text: &str, expires_delta: i64) -> NewMcpToken {
    NewMcpToken {
        id: id.into(),
        name: "laptop".into(),
        prefix: McpTokenRules::display_prefix(text),
        person_id: person.into(),
        token_hash: McpTokenRules::hash(text),
        scopes: McpScope::defaults(),
        created_by: "admin".into(),
        created_at: NOW,
        expires_at: NOW + expires_delta,
    }
}

#[test]
fn mcp_token_rules_validate_prefix_and_sha256_full_token() {
    let generated = McpTokenRules::make();
    assert!(McpTokenRules::is_well_formed(&generated));
    assert_eq!(McpTokenRules::display_prefix(&generated).len(), 8);
    assert!(!McpTokenRules::is_well_formed("msb_ab12cd34_xxx"));
    assert!(!McpTokenRules::is_well_formed("msk_short"));
}

#[test]
fn token_found_by_hash_and_raw_text_never_stored() {
    let env = setup_mcp();
    let text = format!("msk_{}", "q".repeat(43));
    env.tokens
        .create(&sample_token("mt-1", "mp-1", &text, 86_400))
        .expect("create token");
    let found = env
        .tokens
        .find_by_hash(&McpTokenRules::hash(&text))
        .expect("find")
        .expect("exists");
    assert_eq!(found.name, "laptop");
    assert_eq!(found.person_id, "mp-1");
    assert_eq!(found.scopes, McpScope::defaults());
    assert_eq!(found.prefix, "qqqqqqqq");
    assert!(env
        .tokens
        .find_by_hash(&McpTokenRules::hash(&format!("msk_{}", "z".repeat(43))))
        .expect("other")
        .is_none());

    let raw_present: i64 = env
        .conn
        .lock()
        .query_row(
            "SELECT COUNT(*) FROM api_tokens WHERE prefix = ?1 OR token_hash = ?1",
            params![text],
            |r| r.get(0),
        )
        .expect("raw check");
    assert_eq!(raw_present, 0);
}

#[test]
fn revoked_and_expired_tokens_report_refusal_state() {
    let env = setup_mcp();
    let text = format!("msk_{}", "a".repeat(43));
    env.tokens
        .create(&sample_token("mt-1", "mp-1", &text, 100))
        .expect("create");
    let tok = env.tokens.get("mt-1").expect("get").expect("tok");
    assert_eq!(tok.refusal(NOW), None);
    assert_eq!(tok.refusal(NOW + 100), Some("expired"));
    assert!(env.tokens.revoke("mt-1", NOW).expect("revoke 1"));
    assert!(!env.tokens.revoke("mt-1", NOW).expect("revoke 2"));
    assert_eq!(
        env.tokens
            .get("mt-1")
            .expect("get")
            .and_then(|t| t.refusal(NOW)),
        Some("revoked")
    );
}

#[test]
fn token_last_used_at_throttled_to_60_seconds() {
    let env = setup_mcp();
    let text = format!("msk_{}", "a".repeat(43));
    env.tokens
        .create(&sample_token("mt-1", "mp-1", &text, 86_400))
        .expect("create");
    assert!(env.tokens.touch("mt-1", NOW).expect("touch 0"));
    assert!(
        !env.tokens.touch("mt-1", NOW + 30).expect("touch +30s"),
        "throttled inside 60s window"
    );
    assert_eq!(
        env.tokens.get("mt-1").expect("get").and_then(|t| t.last_used_at),
        Some(NOW)
    );
    assert!(env.tokens.touch("mt-1", NOW + 61).expect("touch +61s"));
    assert_eq!(
        env.tokens.get("mt-1").expect("get").and_then(|t| t.last_used_at),
        Some(NOW + 61)
    );
    assert_eq!(env.tokens.last_used("mp-1").expect("last_used"), Some(NOW + 61));
}

#[test]
fn duplicate_token_hash_is_rejected_and_client_metadata_and_live_count_work() {
    let env = setup_mcp();
    let text_a = format!("msk_{}", "a".repeat(43));
    let text_b = format!("msk_{}", "b".repeat(43));
    env.tokens
        .create(&sample_token("mt-1", "mp-1", &text_a, 86_400))
        .expect("t1");
    assert!(
        env.tokens
            .create(&sample_token("mt-dup", "mp-1", &text_a, 86_400))
            .is_err(),
        "same hash cannot be stored twice"
    );
    env.tokens
        .create(&sample_token("mt-2", "mp-1", &text_b, 86_400))
        .expect("t2");
    assert_eq!(env.tokens.live_count("mp-1").expect("live_count"), 2);
    assert_eq!(env.tokens.list().expect("list").len(), 2);

    env.tokens
        .set_client("mt-1", Some("claude-code"), Some("2.0.1"))
        .expect("set_client");
    let t1 = env.tokens.get("mt-1").expect("get").expect("t1");
    assert_eq!(t1.client_name.as_deref(), Some("claude-code"));
    assert_eq!(t1.client_version.as_deref(), Some("2.0.1"));
    env.tokens
        .set_client("mt-1", None, None)
        .expect("clear client");
    assert!(env
        .tokens
        .get("mt-1")
        .expect("get")
        .and_then(|t| t.client_name)
        .is_none());

    env.tokens.revoke("mt-2", NOW).expect("revoke mt-2");
    assert_eq!(env.tokens.live_count("mp-1").expect("live_count after"), 1);
}

#[test]
fn person_found_by_name_case_insensitive_and_duplicates_rejected() {
    let env = setup_mcp();
    assert_eq!(
        env.people
            .find_by_name("ayu")
            .expect("find")
            .map(|p| p.id),
        Some("mp-1".into())
    );
    assert!(matches!(
        env.people.create(
            "mp-2",
            "Ayu",
            &BTreeSet::from([McpScope::Read]),
            McpQuotas::defaults(),
            NOW
        ),
        Err(McpStoreError::NameTaken)
    ));
    assert!(matches!(
        env.people.create(
            "mp-3",
            "AYU",
            &BTreeSet::from([McpScope::Read]),
            McpQuotas::defaults(),
            NOW
        ),
        Err(McpStoreError::NameTaken)
    ));
    assert_eq!(
        env.people
            .get("mp-1")
            .expect("get")
            .map(|p| p.actor()),
        Some("mcp:Ayu".into())
    );
}

#[test]
fn person_change_scopes_quotas_and_enable_disable() {
    let env = setup_mcp();
    let read_only = BTreeSet::from([McpScope::Read]);
    env.people
        .change("mp-1", Some(&read_only), None)
        .expect("change scopes");
    let p1 = env.people.get("mp-1").expect("get").expect("p1");
    assert_eq!(p1.scopes, read_only);
    assert_eq!(p1.quotas, McpQuotas::defaults());

    let tight = McpQuotas {
        max_vms: 1,
        max_vcpu: 1,
        max_ram_mb: 512,
        max_disk_gb: 1,
        creates_per_day: 1,
        gpu_memory_gb: 1,
    };
    env.people
        .change("mp-1", None, Some(tight))
        .expect("change quotas");
    let p2 = env.people.get("mp-1").expect("get").expect("p2");
    assert_eq!(p2.quotas, tight);
    assert_eq!(p2.scopes, read_only);
    assert!(matches!(
        env.people.change("mp-nope", Some(&read_only), None),
        Err(McpStoreError::NotFound)
    ));

    assert!(env.people.disable("mp-1", NOW).expect("disable 1"));
    assert!(!env.people.disable("mp-1", NOW).expect("disable 2"));
    assert!(env.people.get("mp-1").expect("get").expect("p").is_disabled());
    assert!(env.people.enable("mp-1").expect("enable 1"));
    assert!(!env.people.enable("mp-1").expect("enable 2"));
    assert!(!env.people.get("mp-1").expect("get").expect("p").is_disabled());
}

#[test]
fn workloads_share_person_quota_attach_mark_deleted_and_partial_unique_index() {
    let env = setup_mcp();
    env.people
        .create(
            "mp-2",
            "Budi",
            &BTreeSet::from([McpScope::Read]),
            McpQuotas::defaults(),
            NOW,
        )
        .expect("Budi");
    env.tokens
        .create(&sample_token(
            "mt-1",
            "mp-1",
            &format!("msk_{}", "a".repeat(43)),
            86_400,
        ))
        .expect("mt-1");
    env.tokens
        .create(&sample_token(
            "mt-2",
            "mp-1",
            &format!("msk_{}", "b".repeat(43)),
            86_400,
        ))
        .expect("mt-2");

    let big = McpWish::new(2, 4_096, 40, None);
    let r1 = env
        .workloads
        .reserve(&NewMcpWorkload {
            person_id: "mp-1".into(),
            token_id: "mt-1".into(),
            machine_id: "mini".into(),
            request_id: "mr-1".into(),
            idempotency_key: None,
            wish: big,
            created_at: NOW,
        })
        .expect("r1");
    let r2 = env
        .workloads
        .reserve(&NewMcpWorkload {
            person_id: "mp-1".into(),
            token_id: "mt-2".into(),
            machine_id: "mini".into(),
            request_id: "mr-2".into(),
            idempotency_key: None,
            wish: big,
            created_at: NOW,
        })
        .expect("r2");

    assert_eq!(
        env.workloads.usage("mp-1", NOW).expect("usage mp-1"),
        McpUsage {
            alive_vms: 2,
            vcpu: 4,
            ram_mb: 8_192,
            disk_gb: 80,
            creates_last_day: 2,
        }
    );
    assert_eq!(
        env.workloads.usage("mp-2", NOW).expect("usage mp-2"),
        McpUsage::default()
    );
    assert_eq!(
        env.workloads.active_for_person("mp-1").expect("active").len(),
        2
    );
    assert_eq!(
        env.workloads
            .creates_since("mp-1", NOW - 86_400)
            .expect("creates_since"),
        2
    );

    env.workloads.attach_command(r1, "cmd-1").expect("cmd");
    assert_eq!(
        env.workloads
            .row_for_request("mr-1")
            .expect("row_for_request")
            .and_then(|w| w.command_id),
        Some("cmd-1".into())
    );
    env.workloads.attach_workload(r1, "vm-1").expect("attach vm-1");
    assert!(
        env.workloads.attach_workload(r2, "vm-1").is_err(),
        "partial unique index (machine_id, workload_id) WHERE workload_id IS NOT NULL"
    );
    assert!(env
        .workloads
        .find("mp-1", "mini", "vm-1")
        .expect("owner sees vm-1")
        .is_some());
    assert!(env
        .workloads
        .find("mp-2", "mini", "vm-1")
        .expect("other person sees nothing")
        .is_none());

    env.workloads.mark_deleted(r1, NOW).expect("mark_deleted");
    assert_eq!(
        env.workloads.usage("mp-1", NOW).expect("after delete"),
        McpUsage {
            alive_vms: 1,
            vcpu: 2,
            ram_mb: 4_096,
            disk_gb: 40,
            creates_last_day: 2,
        }
    );
    assert_eq!(
        env.workloads
            .usage("mp-1", NOW + 86_401)
            .expect("after 24h")
            .creates_last_day,
        0
    );

    // Removing reservation frees both alive slot and daily count
    env.workloads.remove(r2).expect("remove r2");
    assert_eq!(
        env.workloads.active_for_person("mp-1").expect("active").len(),
        0
    );
}

#[test]
fn requests_idempotency_per_person_settlement_and_public_key_lookup() {
    let env = setup_mcp();
    env.people
        .create(
            "mp-2",
            "Budi",
            &BTreeSet::from([McpScope::Read]),
            McpQuotas::defaults(),
            NOW,
        )
        .expect("Budi");
    env.tokens
        .create(&sample_token(
            "mt-1",
            "mp-1",
            &format!("msk_{}", "a".repeat(43)),
            86_400,
        ))
        .expect("mt-1");
    env.tokens
        .create(&sample_token(
            "mt-budi",
            "mp-2",
            &format!("msk_{}", "c".repeat(43)),
            86_400,
        ))
        .expect("mt-budi");

    let mut params_with_key = Map::new();
    params_with_key.insert("size".into(), Value::String("small".into()));
    params_with_key.insert(
        "ssh_public_key".into(),
        Value::String("ssh-ed25519 AAAA".into()),
    );

    let (first, c1) = env
        .requests
        .create(&NewMcpRequest {
            id: "mr-1".into(),
            person_id: "mp-1".into(),
            token_id: "mt-1".into(),
            kind: McpRequestKind::Create,
            params: params_with_key,
            idempotency_key: Some("k1".into()),
            created_at: NOW,
        })
        .expect("create mr-1");
    assert!(c1);
    assert_eq!(first.state, McpRequestState::Running);

    let (second, c2) = env
        .requests
        .create(&NewMcpRequest {
            id: "mr-2".into(),
            person_id: "mp-1".into(),
            token_id: "mt-1".into(),
            kind: McpRequestKind::Create,
            params: Map::new(),
            idempotency_key: Some("k1".into()),
            created_at: NOW,
        })
        .expect("repeat k1");
    assert!(!c2);
    assert_eq!(second.id, "mr-1");
    assert!(env.requests.get("mr-2").expect("mr-2 not stored").is_none());

    // Another person can use same idempotency key
    let (_, c3) = env
        .requests
        .create(&NewMcpRequest {
            id: "mr-budi".into(),
            person_id: "mp-2".into(),
            token_id: "mt-budi".into(),
            kind: McpRequestKind::Create,
            params: Map::new(),
            idempotency_key: Some("k1".into()),
            created_at: NOW,
        })
        .expect("budi k1");
    assert!(c3);

    // Public key lookup and clearing
    assert_eq!(
        env.requests
            .with_public_key("mp-1")
            .expect("with_pk")
            .iter()
            .map(|r| r.id.as_str())
            .collect::<Vec<_>>(),
        vec!["mr-1"]
    );
    let mut cleaned = Map::new();
    cleaned.insert("size".into(), Value::String("small".into()));
    env.requests.set_params("mr-1", &cleaned).expect("set_params");
    assert!(env.requests.with_public_key("mp-1").expect("cleared").is_empty());

    // Settle once: second settle ignored
    assert_eq!(env.requests.unfinished("mp-1").expect("unfinished").len(), 1);
    env.requests.set_command("mr-1", "cmd-9").expect("set_command");
    let mut ok_res = Map::new();
    ok_res.insert("vm".into(), Value::String("vm-1".into()));
    assert!(env
        .requests
        .settle("mr-1", McpRequestState::Done, &ok_res)
        .expect("settle done"));
    let mut late_res = Map::new();
    late_res.insert("message".into(), Value::String("late".into()));
    assert!(!env
        .requests
        .settle("mr-1", McpRequestState::Failed, &late_res)
        .expect("late settle ignored"));

    let settled = env.requests.get("mr-1").expect("get").expect("mr-1");
    assert_eq!(settled.state, McpRequestState::Done);
    assert_eq!(settled.command_id.as_deref(), Some("cmd-9"));
    assert_eq!(
        settled.result.as_ref().and_then(|m| m.get("vm")),
        Some(&Value::String("vm-1".into()))
    );
    assert!(env.requests.unfinished("mp-1").expect("unfinished").is_empty());
}

#[test]
fn mcp_activity_store_lists_only_mcp_actors_newest_first() {
    let env = setup_mcp();
    {
        let conn = env.conn.lock();
        conn.execute(
            "INSERT INTO audit_log (ts, actor, action, target, detail) VALUES (?1, 'admin', 'machine.remove', NULL, '{}')",
            params![NOW],
        )
        .expect("admin audit");
        conn.execute(
            "INSERT INTO audit_log (ts, actor, action, target, detail) VALUES (?1, 'mcp:Ayu', 'mcp.list_vms', 'mini', '{\"status\":\"ok\"}')",
            params![NOW],
        )
        .expect("ayu audit");
        conn.execute(
            "INSERT INTO audit_log (ts, actor, action, target, detail) VALUES (?1, 'mcp:Budi', 'mcp.create_vm', NULL, '{}')",
            params![NOW + 1],
        )
        .expect("budi audit");
    }
    let rows = env.activity.recent(10).expect("recent");
    assert_eq!(
        rows.iter().map(|r| r.actor.as_str()).collect::<Vec<_>>(),
        vec!["mcp:Budi", "mcp:Ayu"]
    );
    assert_eq!(env.activity.recent(1).expect("limit 1").len(), 1);
}
