//! Ported Sandbox store tests (`TeamAndKeyStoreTests`, `SandboxStoreTests`, `SandboxPanelStoreTests`,
//! `SandboxUsageStoreTests`, `SandboxPortStoreTests`, `SandboxMigrationTests`) + edge cases.

use rusqlite::params;

use crate::sandboxes_store::{
    ApiKeyAuthError, ApiKeyRules, ApiKeyStore, NewSandbox, SandboxEndReason, SandboxPortRecord,
    SandboxPortStore, SandboxShape, SandboxState, SandboxStore, SandboxStoreError,
    SandboxUsageStore, SandboxUsageTotals, TeamLimitReason, TeamLimits, TeamRecord, TeamStore,
    TeamUsage, DEFAULT_TEAM_ID, DEFAULT_TEAM_NAME, REVOKED_KEY_CODE, UNKNOWN_KEY_CODE,
};
use crate::test_support::fixtures::open_root_mem;

const NOW: i64 = 1_800_000_000;
const LATER: i64 = 1_800_000_600;

fn roomy_limits() -> TeamLimits {
    TeamLimits::new(10, 100, 100_000, 100)
}

#[test]
fn sandbox_tables_and_v36_schema_exist() {
    let conn = open_root_mem();
    let guard = conn.lock();
    for table in [
        "teams",
        "api_keys",
        "sandboxes",
        "sandbox_usage",
        "sandbox_ports",
    ] {
        let count: i64 = guard
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                params![table],
                |r| r.get(0),
            )
            .expect("query table");
        assert_eq!(count, 1, "missing table {table}");
    }
}

#[test]
fn default_our_apps_team_seeds_standard_limits_idempotently() {
    let conn = open_root_mem();
    let teams = TeamStore::from_conn(conn);
    let first = teams.ensure_default_team(NOW).expect("seed Our apps");
    assert_eq!(first.id, DEFAULT_TEAM_ID);
    assert_eq!(first.name, DEFAULT_TEAM_NAME);
    assert_eq!(
        first.limits,
        TeamLimits::new(10, 8, 8_192, 60),
        "default Our apps limits"
    );
    let second = teams
        .ensure_default_team(LATER)
        .expect("idempotent ensure_default_team");
    assert_eq!(second, first);
}

#[test]
fn team_round_trips_with_its_limits_and_serialization() {
    let conn = open_root_mem();
    let teams = TeamStore::from_conn(conn);
    let limits = TeamLimits::new(3, 6, 4_096, 12);
    let made = teams
        .create("team-1", "Onyenza", limits, NOW)
        .expect("create team");
    assert_eq!(
        made,
        TeamRecord {
            id: "team-1".into(),
            name: "Onyenza".into(),
            created_at: NOW,
            limits,
        }
    );
    assert_eq!(teams.get("team-1").expect("get"), Some(made.clone()));
    assert_eq!(teams.limits_of("team-1").expect("limits"), Some(limits));
    assert_eq!(
        teams.name_of("team-1").expect("name").as_deref(),
        Some("Onyenza")
    );
    assert_eq!(teams.list().expect("list"), vec![made.clone()]);
    let json = serde_json::to_string(&made).expect("json");
    assert!(json.contains("\"createdAt\":"));
    assert!(json.contains("\"maxRunning\":3"));
}

#[test]
fn team_name_uniqueness_is_case_insensitive() {
    let conn = open_root_mem();
    let teams = TeamStore::from_conn(conn);
    teams
        .create("team-a", "Team A", TeamLimits::standard(), NOW)
        .expect("create Team A");
    teams
        .create("team-b", "Team B", TeamLimits::standard(), NOW)
        .expect("create Team B");
    assert_eq!(
        teams
            .find_by_name("team a")
            .expect("find lower")
            .map(|t| t.id),
        Some("team-a".into())
    );
    assert_eq!(
        teams
            .find_by_name("TEAM B")
            .expect("find upper")
            .map(|t| t.id),
        Some("team-b".into())
    );
    assert!(teams.find_by_name("Team C").expect("find missing").is_none());
    assert!(
        teams
            .create("team-a2", "TEAM A", TeamLimits::standard(), NOW)
            .is_err(),
        "COLLATE NOCASE duplicate name must fail"
    );
}

#[test]
fn changed_team_limit_is_read_back() {
    let conn = open_root_mem();
    let teams = TeamStore::from_conn(conn);
    teams
        .create("team-1", "Team 1", TeamLimits::standard(), NOW)
        .expect("create");
    let tighter = TeamLimits::new(1, 2, 1_024, 5);
    assert!(teams.set_limits(tighter, "team-1").expect("set_limits"));
    assert!(!teams.set_limits(tighter, "nobody").expect("missing team"));
    assert_eq!(teams.limits_of("team-1").expect("limits"), Some(tighter));
}

#[test]
fn api_key_rules_parse_and_reject_malformed_keys() {
    let issued = ApiKeyRules::issue();
    assert!(issued.prefix.starts_with("msb_"));
    assert_eq!(issued.prefix.len(), 12);
    assert_eq!(issued.key.len(), 56);
    let parsed = ApiKeyRules::parse(&issued.key).expect("parse valid");
    assert_eq!(parsed.prefix, issued.prefix);
    assert_eq!(parsed.secret.len(), 43);
    assert!(ApiKeyRules::parse("msb_UPPER123_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa").is_none());
    assert!(ApiKeyRules::parse("msk_ab12cd34_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa").is_none());
    assert!(ApiKeyRules::parse("msb_ab12cd34_short").is_none());
}

#[test]
fn key_cannot_be_stored_twice_by_prefix() {
    let conn = open_root_mem();
    let teams = TeamStore::from_conn(conn.clone());
    let keys = ApiKeyStore::from_conn(conn);
    teams
        .create("team", "Team", TeamLimits::standard(), NOW)
        .expect("team");
    keys.create("one", "team", "msb_ab12cd34", "h", NOW)
        .expect("first key");
    assert!(keys
        .create("two", "team", "msb_ab12cd34", "h", NOW)
        .is_err());
}

#[test]
fn key_keeps_only_prefix_and_hash_and_authenticates() {
    let conn = open_root_mem();
    let teams = TeamStore::from_conn(conn.clone());
    let keys = ApiKeyStore::from_conn(conn.clone());
    teams
        .create("team-a", "Team A", TeamLimits::standard(), NOW)
        .expect("team");
    let issued = ApiKeyRules::issue();
    keys.create("key-1", "team-a", &issued.prefix, &issued.secret_hash, NOW)
        .expect("store key");

    let stored = keys.get("key-1").expect("get").expect("present");
    assert_eq!(stored.prefix, issued.prefix);
    assert!(stored.last_used_at.is_none());
    assert!(stored.revoked_at.is_none());

    let shown = serde_json::to_string(&keys.list("team-a").expect("list")).expect("json");
    assert!(shown.contains(&issued.prefix));
    assert!(!shown.contains(&issued.key));
    assert!(!shown.contains(&issued.secret_hash));

    let raw_count: i64 = conn
        .lock()
        .query_row(
            "SELECT COUNT(*) FROM api_keys WHERE prefix = ?1 OR secret_hash = ?1",
            params![issued.key],
            |r| r.get(0),
        )
        .expect("raw check");
    assert_eq!(raw_count, 0);

    let accepted = keys
        .authenticate(&issued.key, NOW + 30)
        .expect("authenticate");
    assert_eq!(accepted.team, "team-a");
    assert_eq!(
        keys.get("key-1").expect("get").and_then(|k| k.last_used_at),
        Some(NOW + 30)
    );
}

#[test]
fn wrong_secret_is_refused_with_invalid_key_code() {
    let conn = open_root_mem();
    let teams = TeamStore::from_conn(conn.clone());
    let keys = ApiKeyStore::from_conn(conn);
    teams
        .create("team-1", "Team 1", TeamLimits::standard(), NOW)
        .expect("team");
    let issued = ApiKeyRules::issue();
    keys.create("key-1", "team-1", &issued.prefix, &issued.secret_hash, NOW)
        .expect("store");
    let wrong = ApiKeyRules::text(&issued.prefix, &"b".repeat(43));
    let err = keys.authenticate(&wrong, NOW).expect_err("wrong secret");
    match err {
        ApiKeyAuthError::Refused(r) => assert_eq!(r.code, UNKNOWN_KEY_CODE),
        other => panic!("unexpected error: {other}"),
    }
    assert!(keys
        .get("key-1")
        .expect("get")
        .and_then(|k| k.last_used_at)
        .is_none());
}

#[test]
fn revoked_key_is_refused_with_revoked_code_and_revoke_is_idempotent() {
    let conn = open_root_mem();
    let teams = TeamStore::from_conn(conn.clone());
    let keys = ApiKeyStore::from_conn(conn);
    teams
        .create("team-a", "Team A", TeamLimits::standard(), NOW)
        .expect("team a");
    teams
        .create("team-b", "Team B", TeamLimits::standard(), NOW)
        .expect("team b");
    let issued = ApiKeyRules::issue();
    keys.create("key-1", "team-a", &issued.prefix, &issued.secret_hash, NOW)
        .expect("store");

    assert!(
        !keys.revoke("key-1", "team-b", LATER).expect("wrong team"),
        "cannot revoke through another team"
    );
    assert!(keys.revoke("key-1", "team-a", LATER).expect("first revoke"));
    assert!(
        !keys
            .revoke("key-1", "team-a", LATER + 60)
            .expect("second revoke"),
        "second revoke changes nothing"
    );
    assert_eq!(
        keys.get("key-1").expect("get").and_then(|k| k.revoked_at),
        Some(LATER)
    );
    let err = keys.authenticate(&issued.key, LATER).expect_err("revoked");
    match err {
        ApiKeyAuthError::Refused(r) => assert_eq!(r.code, REVOKED_KEY_CODE),
        other => panic!("unexpected: {other}"),
    }
}

#[test]
fn panel_lists_every_teams_keys_newest_first() {
    let conn = open_root_mem();
    let teams = TeamStore::from_conn(conn.clone());
    let keys = ApiKeyStore::from_conn(conn);
    teams
        .create("team-a", "Team A", TeamLimits::standard(), NOW)
        .expect("a");
    teams
        .create("team-b", "Team B", TeamLimits::standard(), NOW)
        .expect("b");
    let k1 = ApiKeyRules::issue();
    let k2 = ApiKeyRules::issue();
    keys.create("key-old", "team-a", &k1.prefix, &k1.secret_hash, NOW)
        .expect("k1");
    keys.create("key-new", "team-b", &k2.prefix, &k2.secret_hash, LATER)
        .expect("k2");
    let listed = keys.list_all(500).expect("list_all");
    assert_eq!(
        listed.iter().map(|k| k.id.as_str()).collect::<Vec<_>>(),
        vec!["key-new", "key-old"]
    );
    assert_eq!(
        listed.iter().map(|k| k.team.as_str()).collect::<Vec<_>>(),
        vec!["team-b", "team-a"]
    );
}

#[test]
fn team_cascade_delete_removes_keys_and_sandboxes() {
    let conn = open_root_mem();
    let teams = TeamStore::from_conn(conn.clone());
    let keys = ApiKeyStore::from_conn(conn.clone());
    let sandboxes = SandboxStore::from_conn(conn.clone());
    teams
        .create("team-del", "Delete Me", TeamLimits::standard(), NOW)
        .expect("team");
    let issued = ApiKeyRules::issue();
    keys.create("k-del", "team-del", &issued.prefix, &issued.secret_hash, NOW)
        .expect("key");
    let new_sbx = NewSandbox::new(
        "sbx-del",
        "team-del",
        "m1",
        "base",
        SandboxShape::default(),
        LATER,
        SandboxState::Running,
    );
    sandboxes
        .create(&new_sbx, TeamLimits::standard(), NOW)
        .expect("sbx");

    conn.lock()
        .execute("DELETE FROM teams WHERE id = 'team-del'", [])
        .expect("delete team");
    assert!(keys.get("k-del").expect("key gone").is_none());
    assert!(sandboxes.get("sbx-del").expect("sbx gone").is_none());
}

#[test]
fn sandbox_cannot_use_nonexistent_team() {
    let conn = open_root_mem();
    let sandboxes = SandboxStore::from_conn(conn);
    let new_sbx = NewSandbox::new(
        "s",
        "nobody",
        "m",
        "base",
        SandboxShape::default(),
        NOW + 300,
        SandboxState::Running,
    );
    assert!(sandboxes
        .create(&new_sbx, TeamLimits::standard(), NOW)
        .is_err());
}

#[test]
fn sandbox_round_trips_lists_newest_first_and_rejects_duplicate_id() {
    let conn = open_root_mem();
    let teams = TeamStore::from_conn(conn.clone());
    let store = SandboxStore::from_conn(conn);
    teams
        .create("team-1", "Team", TeamLimits::standard(), NOW)
        .expect("team");
    let shape = SandboxShape::new(2, 512, 1_024);
    let s1 = NewSandbox::new(
        "old",
        "team-1",
        "m1",
        "base",
        shape,
        NOW + 300,
        SandboxState::Running,
    );
    let made = store.create(&s1, roomy_limits(), NOW).expect("create old");
    assert_eq!(store.get("old").expect("get"), Some(made.clone()));
    assert_eq!(made.shape(), shape);
    assert_eq!(made.remaining_seconds(NOW), 300);
    assert!(store.get("nobody").expect("missing").is_none());
    assert!(store.create(&s1, roomy_limits(), NOW).is_err(), "dup id");

    let s2 = NewSandbox::new(
        "new",
        "team-1",
        "m1",
        "base",
        shape,
        NOW + 310,
        SandboxState::Running,
    );
    store
        .create(&s2, roomy_limits(), NOW + 10)
        .expect("create new");
    let ids: Vec<String> = store
        .list("team-1", 100)
        .expect("list")
        .into_iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(ids, vec!["new", "old"]);
    assert!(store.list("nobody", 100).expect("empty").is_empty());
}

#[test]
fn sandbox_limits_refuse_running_vcpu_ram_and_hourly_quotas() {
    let conn = open_root_mem();
    let teams = TeamStore::from_conn(conn.clone());
    let store = SandboxStore::from_conn(conn);
    teams
        .create("team-1", "Team", TeamLimits::standard(), NOW)
        .expect("team");
    let shape = SandboxShape::new(2, 512, 1_024);
    let mk = |id: &str, at: i64| {
        NewSandbox::new(
            id,
            "team-1",
            "m1",
            "base",
            shape,
            at + 300,
            SandboxState::Running,
        )
    };

    // 1. Running limit
    let tight_run = TeamLimits::new(1, 100, 100_000, 100);
    store
        .create(&mk("one", NOW), tight_run, NOW)
        .expect("first fits");
    match store.create(&mk("two", NOW), tight_run, NOW) {
        Err(SandboxStoreError::LimitRefused(r)) => {
            assert_eq!(r.reason, TeamLimitReason::TooManyRunning)
        }
        other => panic!("expected TooManyRunning, got {other:?}"),
    }

    // 2. vCPU limit
    let tight_cpu = TeamLimits::new(10, 3, 100_000, 100);
    match store.create(&mk("two", NOW), tight_cpu, NOW) {
        Err(SandboxStoreError::LimitRefused(r)) => {
            assert_eq!(r.reason, TeamLimitReason::TooMuchVcpu)
        }
        other => panic!("expected TooMuchVcpu, got {other:?}"),
    }

    // 3. RAM limit
    let tight_ram = TeamLimits::new(10, 100, 512, 100);
    match store.create(&mk("two", NOW), tight_ram, NOW) {
        Err(SandboxStoreError::LimitRefused(r)) => {
            assert_eq!(r.reason, TeamLimitReason::TooMuchRam)
        }
        other => panic!("expected TooMuchRam, got {other:?}"),
    }

    // 4. Hourly limit counts ended sandboxes in window, then clears after 3600s
    let tight_hour = TeamLimits::new(10, 100, 100_000, 1);
    store
        .end("one", NOW + 60, SandboxEndReason::Deleted)
        .expect("end one");
    match store.create(&mk("two", NOW + 120), tight_hour, NOW + 120) {
        Err(SandboxStoreError::LimitRefused(r)) => {
            assert_eq!(r.reason, TeamLimitReason::TooManyPerHour)
        }
        other => panic!("expected TooManyPerHour, got {other:?}"),
    }
    assert_eq!(
        store.count_created_since("team-1", NOW).expect("count"),
        1
    );
    let after_window = NOW + TeamLimits::HOURLY_WINDOW_SECONDS + 1;
    store
        .create(&mk("three", after_window), tight_hour, after_window)
        .expect("after 1h window passes");
}

#[test]
fn paused_sandbox_frees_slot_and_ram_and_can_resume() {
    let conn = open_root_mem();
    let teams = TeamStore::from_conn(conn.clone());
    let store = SandboxStore::from_conn(conn);
    teams
        .create("team-1", "Team", TeamLimits::standard(), NOW)
        .expect("team");
    let shape = SandboxShape::new(2, 512, 1_024);
    let tight = TeamLimits::new(1, 2, 512, 100);
    let s1 = NewSandbox::new(
        "one",
        "team-1",
        "m1",
        "base",
        shape,
        NOW + 300,
        SandboxState::Running,
    );
    store.create(&s1, tight, NOW).expect("create one");
    assert!(store.pause("one").expect("pause"));

    let s2 = NewSandbox::new(
        "two",
        "team-1",
        "m1",
        "base",
        shape,
        NOW + 300,
        SandboxState::Running,
    );
    store.create(&s2, tight, NOW).expect("create two while one paused");
    let usage = store.team_usage("team-1", NOW).expect("usage");
    assert_eq!(
        usage,
        TeamUsage {
            running: 1,
            vcpu: 2,
            ram_mb: 512,
            created_last_hour: 2,
        }
    );
    assert!(store.resume("one").expect("resume"));
    assert_eq!(
        store.team_usage("nobody", NOW).expect("nobody"),
        TeamUsage {
            running: 0,
            vcpu: 0,
            ram_mb: 0,
            created_last_hour: 0,
        }
    );
}

#[test]
fn list_alive_ending_idempotency_set_end_at_and_unknown_state_error() {
    let conn = open_root_mem();
    let teams = TeamStore::from_conn(conn.clone());
    let store = SandboxStore::from_conn(conn.clone());
    teams
        .create("team-a", "Team A", TeamLimits::standard(), NOW)
        .expect("a");
    teams
        .create("team-b", "Team B", TeamLimits::standard(), NOW)
        .expect("b");
    for (id, team) in [("one", "team-a"), ("two", "team-b"), ("three", "team-a")] {
        let s = NewSandbox::new(
            id,
            team,
            "m1",
            "base",
            SandboxShape::default(),
            LATER,
            SandboxState::Running,
        );
        store.create(&s, roomy_limits(), NOW).expect("create");
    }

    let first_end = store
        .end("one", NOW + 60, SandboxEndReason::Timeout)
        .expect("end")
        .expect("row");
    assert_eq!(first_end.state, SandboxState::Ended);
    assert_eq!(first_end.ended_at, Some(NOW + 60));
    assert_eq!(first_end.ended_reason, Some(SandboxEndReason::Timeout));

    let second_end = store
        .end("one", NOW + 90, SandboxEndReason::Deleted)
        .expect("end2")
        .expect("row");
    assert_eq!(second_end.ended_at, Some(NOW + 60));
    assert_eq!(second_end.ended_reason, Some(SandboxEndReason::Timeout));
    assert!(store
        .end("nobody", NOW, SandboxEndReason::Deleted)
        .expect("missing")
        .is_none());

    let alive_ids: Vec<String> = store
        .list_alive(100)
        .expect("alive")
        .into_iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(alive_ids, vec!["two", "three"]);

    assert!(store.set_end_at("two", NOW + 900).expect("set_end_at"));
    assert_eq!(
        store.get("two").expect("get").map(|r| r.end_at),
        Some(NOW + 900)
    );
    assert!(!store.set_end_at("one", NOW + 900).expect("ended cannot move"));
    assert!(!store
        .set_state("one", SandboxState::Running)
        .expect("ended cannot revive"));
    assert!(!store
        .set_state("two", SandboxState::Ended)
        .expect("set_state Ended refused"));

    conn.lock()
        .execute(
            "INSERT INTO sandboxes (id, team, machine, state, template, vcpu, ram_mb, disk_mb, created_at, end_at)
             VALUES ('odd', 'team-a', 'm1', 'sleeping', 'base', 2, 512, 1024, ?1, ?2)",
            params![NOW, LATER],
        )
        .expect("insert odd");
    match store.get("odd") {
        Err(SandboxStoreError::UnknownState(s)) => assert_eq!(s, "sleeping"),
        other => panic!("expected UnknownState, got {other:?}"),
    }
}

#[test]
fn sandbox_usage_ledger_totals_by_team_backwards_clock_and_daily() {
    let conn = open_root_mem();
    let usage = SandboxUsageStore::from_conn(conn);
    let shape = SandboxShape::new(2, 512, 10_240);

    let r1 = usage
        .record("team-a", "one", NOW, LATER, shape)
        .expect("r1");
    assert_eq!(r1.totals, SandboxUsageTotals::new(600, 1_200, 600 * 512));
    usage
        .record("team-a", "two", NOW, NOW + 60, shape)
        .expect("r2");
    usage
        .record("team-b", "three", NOW, NOW + 30, shape)
        .expect("r3");

    //Newest first in list
    let listed: Vec<String> = usage
        .list("team-a", 100)
        .expect("list")
        .into_iter()
        .map(|r| r.sandbox)
        .collect();
    assert_eq!(listed, vec!["one", "two"]);
    assert_eq!(usage.list("team-a", 0).expect("min clamp").len(), 1);

    // Team totals & window
    assert_eq!(
        usage.all_totals("team-a").expect("all"),
        SandboxUsageTotals::new(660, 1_320, 660 * 512)
    );
    assert_eq!(
        usage.totals("team-a", NOW + 100, LATER).expect("window"),
        SandboxUsageTotals::new(600, 1_200, 600 * 512)
    );
    assert_eq!(
        usage.all_totals("nobody").expect("nobody"),
        SandboxUsageTotals::new(0, 0, 0)
    );

    // Totals by team
    let by_team = usage.totals_by_team(NOW - 60, LATER, 200).expect("by_team");
    assert_eq!(by_team.len(), 2);
    assert_eq!(by_team[0].team, "team-a");
    assert_eq!(by_team[0].sandboxes, 2);
    assert_eq!(by_team[0].totals.seconds, 660);
    assert_eq!(by_team[1].team, "team-b");
    assert_eq!(by_team[1].totals.seconds, 30);
    assert!(usage
        .totals_by_team(LATER + 10, LATER + 60, 200)
        .expect("outside")
        .is_empty());

    // Daily usage
    let days = usage
        .daily_usage(Some("team-a"), NOW - 60, LATER, 420)
        .expect("daily");
    assert_eq!(days.len(), 1);
    assert_eq!(days[0].sandboxes, 2);
    assert_eq!(days[0].totals.seconds, 660);

    // Backwards clock counts zero
    let backwards = usage
        .record("team-a", "odd", NOW, NOW - 5, shape)
        .expect("backwards");
    assert_eq!(backwards.totals, SandboxUsageTotals::new(0, 0, 0));
}

#[test]
fn sandbox_port_expose_idempotency_uniqueness_bounds_and_cascade() {
    let conn = open_root_mem();
    let teams = TeamStore::from_conn(conn.clone());
    let sandboxes = SandboxStore::from_conn(conn.clone());
    let ports = SandboxPortStore::from_conn(conn.clone());
    teams
        .create("team", "Team", TeamLimits::standard(), NOW)
        .expect("team");
    let sbx_id = "abcdefghij0123456789";
    sandboxes
        .create(
            &NewSandbox::new(
                sbx_id,
                "team",
                "m1",
                "base",
                SandboxShape::default(),
                LATER,
                SandboxState::Running,
            ),
            TeamLimits::standard(),
            NOW,
        )
        .expect("sbx");

    // Expose port
    let (made, created) = ports
        .expose(sbx_id, 8080, "6dq5fq5uuwlio6dj", NOW)
        .expect("expose");
    assert!(created);
    assert_eq!(
        made,
        SandboxPortRecord {
            sandbox: sbx_id.into(),
            port: 8080,
            label: "6dq5fq5uuwlio6dj".into(),
            created_at: NOW,
        }
    );
    assert_eq!(
        ports.find_by_label("6dq5fq5uuwlio6dj").expect("by label"),
        Some(made.clone())
    );
    assert_eq!(
        ports
            .find_by_sandbox_port(sbx_id, 8080)
            .expect("by sbx+port"),
        Some(made.clone())
    );
    assert!(ports.find_by_label("unknown").expect("missing").is_none());

    // Idempotent second expose keeps original label
    let (again, created_again) = ports
        .expose(sbx_id, 8080, "aerukz4jvpg66ajd", NOW + 60)
        .expect("expose again");
    assert!(!created_again);
    assert_eq!(again, made);

    // Second port gets its own label; duplicate label rejected
    ports
        .expose(sbx_id, 8081, "aerukz4jvpg66ajd", NOW)
        .expect("8081");
    assert_eq!(
        ports
            .list(sbx_id)
            .expect("list")
            .into_iter()
            .map(|p| p.port)
            .collect::<Vec<_>>(),
        vec![8080, 8081]
    );
    match ports.expose(sbx_id, 8082, "6dq5fq5uuwlio6dj", NOW) {
        Err(SandboxStoreError::LabelTaken) => {}
        other => panic!("expected LabelTaken, got {other:?}"),
    }

    // Invalid port bounds rejected
    assert!(matches!(
        ports.expose(sbx_id, 0, "lbl0", NOW),
        Err(SandboxStoreError::InvalidPort(0))
    ));
    assert!(matches!(
        ports.expose(sbx_id, 65_536, "lbl65536", NOW),
        Err(SandboxStoreError::InvalidPort(65_536))
    ));

    // Missing sandbox rejected by FK
    assert!(ports.expose("missing-sbx", 8080, "lblx", NOW).is_err());

    // Deleting sandbox cascades its ports
    conn.lock()
        .execute("DELETE FROM sandboxes WHERE id = ?1", params![sbx_id])
        .expect("delete sbx");
    assert!(ports
        .find_by_label("6dq5fq5uuwlio6dj")
        .expect("cascaded")
        .is_none());
    assert!(ports.list(sbx_id).expect("empty").is_empty());
}
