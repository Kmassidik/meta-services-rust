use super::*;
use crate::machines::MachineStore;
use std::collections::HashSet;
use std::path::Path;

const NOW: i64 = 1_800_000_000;

#[test]
fn migrations_run_once_preserve_data_and_have_exact_36_steps_at_v37() {
    let db = Database::open_in_memory().expect("open db");
    Migrations::migrate(&db).expect("first migrate");
    MachineStore::new(&db)
        .enroll("a", "h1", "sealed", None, NOW)
        .expect("enroll");
    Migrations::migrate(&db).expect("second migrate");

    assert_eq!(
        db.query("SELECT COUNT(*) AS n FROM machines", &[]).expect("q")[0].int("n"),
        1
    );
    assert_eq!(
        db.query("SELECT MAX(version) AS v FROM schema_version", &[])
            .expect("q")[0]
            .int("v"),
        Migrations::LATEST
    );
    assert_eq!(
        db.query("SELECT COUNT(*) AS steps FROM schema_version", &[])
            .expect("q")[0]
            .int("steps"),
        36
    );
    let versions: Vec<i64> = db
        .query("SELECT version FROM schema_version ORDER BY version", &[])
        .expect("q")
        .iter()
        .map(|r| r.int("version"))
        .collect();
    assert!(!versions.contains(&15), "step 15 was skipped");
    assert_eq!(versions.first(), Some(&1));
    assert_eq!(versions.last(), Some(&37));
}

#[test]
fn dropped_tables_are_absent_and_expected_tables_exist() {
    let db = Database::open_in_memory().expect("open db");
    Migrations::migrate(&db).expect("migrate");

    let names: HashSet<String> = db
        .query("SELECT name FROM sqlite_master WHERE type = 'table'", &[])
        .expect("tables")
        .iter()
        .map(|r| r.string_owned("name"))
        .collect();

    for dropped in ["local_agents", "scan_runs", "scan_results"] {
        assert!(!names.contains(dropped), "{dropped} must be dropped");
    }
    for required in [
        "machines",
        "workloads",
        "commands",
        "audit_log",
        "enrollments",
        "sessions",
        "settings",
        "bundles",
        "bundle_pins",
        "chat_access",
        "brain_capabilities",
        "brain_usage",
        "admin",
        "machine_settings",
        "remote_keys",
        "remote_machines",
        "workload_ssh_keys",
        "workload_ssh_state",
        "workload_app_state",
        "workload_gpu_booking",
        "teams",
        "api_keys",
        "sandboxes",
        "sandbox_usage",
        "sandbox_ports",
        "api_tokens",
        "token_workloads",
        "mcp_requests",
        "mcp_people",
        "vm_origin",
        "notifications",
        "latency_samples",
        "net_minutes",
        "office_minutes",
        "security_notified",
    ] {
        assert!(names.contains(required), "missing table {required}");
    }
}

#[test]
fn foreign_keys_and_wal_pragmas_enabled_on_disk_db() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("root.sqlite3");
    let db = Database::open(&db_path).expect("open file db");
    Migrations::migrate(&db).expect("migrate");

    let fk = db.query("PRAGMA foreign_keys", &[]).expect("fk")[0].int("foreign_keys");
    assert_eq!(fk, 1);

    let mode = db
        .query("PRAGMA journal_mode", &[])
        .expect("wal")[0]
        .string_owned("journal_mode")
        .to_lowercase();
    assert_eq!(mode, "wal");
}

#[test]
fn reentrant_with_conn_and_nested_savepoint_transactions_work_without_deadlock() {
    let db = Database::open_in_memory().expect("open db");
    Migrations::migrate(&db).expect("migrate");

    db.transaction(|_conn| {
        db.execute(
            "INSERT INTO settings (key, value) VALUES ('outer', '1')",
            &[],
        )?;
        // Nested transaction that fails and rolls back only its savepoint.
        let inner_res: Result<(), DatabaseError> = db.transaction(|_inner| {
            db.execute(
                "INSERT INTO settings (key, value) VALUES ('inner_fail', '2')",
                &[],
            )?;
            Err(DatabaseError::custom("abort inner"))
        });
        assert!(inner_res.is_err());

        // Nested transaction that succeeds.
        db.transaction(|_inner| {
            db.execute(
                "INSERT INTO settings (key, value) VALUES ('inner_ok', '3')",
                &[],
            )?;
            Ok(())
        })?;
        Ok(())
    })
    .expect("outer tx commits");

    let keys: Vec<String> = db
        .query("SELECT key FROM settings ORDER BY key", &[])
        .expect("query")
        .iter()
        .map(|r| r.string_owned("key"))
        .collect();
    assert_eq!(keys, vec!["inner_ok", "outer"]);
}

#[test]
fn outer_transaction_rollback_discards_nested_savepoints() {
    let db = Database::open_in_memory().expect("open db");
    Migrations::migrate(&db).expect("migrate");

    let res: Result<(), DatabaseError> = db.transaction(|_conn| {
        db.transaction(|_inner| {
            db.execute("INSERT INTO settings (key, value) VALUES ('a', '1')", &[])?;
            Ok(())
        })?;
        Err(DatabaseError::custom("abort outer"))
    });
    assert!(res.is_err());
    assert!(db.query("SELECT * FROM settings", &[]).expect("empty").is_empty());
}

#[test]
fn row_accessors_handle_types_and_nulls_cleanly() {
    let db = Database::open_in_memory().expect("open db");
    db.exec("CREATE TABLE t (s TEXT, i INTEGER, r REAL, n TEXT)")
        .expect("create");
    db.execute(
        "INSERT INTO t (s, i, r, n) VALUES (?, ?, ?, ?)",
        &[
            SqlValue::text("hello"),
            SqlValue::Int(42),
            SqlValue::Real(3.5),
            SqlValue::Null,
        ],
    )
    .expect("insert");
    let row = &db.query("SELECT s, i, r, n FROM t", &[]).expect("query")[0];
    assert_eq!(row.string("s"), "hello");
    assert_eq!(row.optional_string("s").as_deref(), Some("hello"));
    assert_eq!(row.string("n"), "");
    assert_eq!(row.optional_string("n"), None);
    assert_eq!(row.int("i"), 42);
    assert_eq!(row.optional_int("n"), None);
    assert_eq!(row.int("n"), 0);
    assert_eq!(row.optional_double("r"), Some(3.5));
    assert_eq!(row.optional_double("i"), Some(42.0));
    assert_eq!(row.optional_double("n"), None);
}

#[test]
fn migration_30_converts_v29_tokens_into_people_and_fails_pending_approvals() {
    let db = Database::open_in_memory().expect("open db");
    Migrations::migrate_up_to(&db, 29).expect("migrate up to 29");

    db.execute(
        "INSERT INTO api_tokens (id, name, prefix, token_hash, scopes_json, quotas_json, auto_approve, created_by, created_at, expires_at) \
         VALUES ('mt-a', 'claude', 'AAAAAAAA', 'h1', '[\"read\",\"create\"]', '{\"max_vms\":2}', 1, 'admin', 100, 9000000000), \
                ('mt-b', 'cursor', 'BBBBBBBB', 'h2', '[\"read\"]', '{\"max_vms\":5}', 0, 'admin', 200, 9000000000), \
                ('mt-c', 'claude', 'CCCCCCCC', 'h3', '[\"read\",\"create\",\"destroy\"]', '{\"max_vms\":7}', 0, 'admin', 300, 9000000000)",
        &[],
    )
    .expect("insert v29 tokens");
    db.execute(
        "INSERT INTO token_workloads (token_id, machine_id, workload_id, request_id, vcpu, ram_mb, disk_gb, created_at) \
         VALUES ('mt-a', 'mini', 'vm-1', 'mr-1', 1, 512, 1, 100)",
        &[],
    )
    .expect("insert v29 token workload");
    db.execute(
        "INSERT INTO mcp_requests (id, token_id, kind, params_json, state, idempotency_key, created_at, expires_at) \
         VALUES ('mr-1', 'mt-a', 'create', '{}', 'done', 'k', 100, 200), \
                ('mr-2', 'mt-a', 'delete', '{}', 'pending_approval', NULL, 100, 200)",
        &[],
    )
    .expect("insert v29 mcp requests");

    Migrations::migrate(&db).expect("migrate to 36");

    let people = db
        .query(
            "SELECT id, name, quotas_json FROM mcp_people ORDER BY name",
            &[],
        )
        .expect("people");
    assert_eq!(people.len(), 2);
    assert_eq!(people[0].string("id"), "mp-mt-c");
    assert_eq!(people[0].string("quotas_json"), "{\"max_vms\":7}");
    assert_eq!(people[1].string("id"), "mp-mt-b");

    let token_a = &db
        .query("SELECT person_id FROM api_tokens WHERE id = 'mt-a'", &[])
        .expect("mt-a")[0];
    assert_eq!(token_a.string("person_id"), "mp-mt-c");

    let wl = &db
        .query("SELECT person_id FROM token_workloads WHERE request_id = 'mr-1'", &[])
        .expect("wl")[0];
    assert_eq!(wl.string("person_id"), "mp-mt-c");

    let req2 = &db
        .query(
            "SELECT state, result_json FROM mcp_requests WHERE id = 'mr-2'",
            &[],
        )
        .expect("mr-2")[0];
    assert_eq!(req2.string("state"), "failed");
    assert!(req2.string("result_json").contains("Approvals were removed"));
}

#[test]
fn migration_30_on_empty_v29_database_and_repeated_migrate_is_harmless() {
    let db = Database::open_in_memory().expect("open db");
    Migrations::migrate_up_to(&db, 29).expect("to 29");
    Migrations::migrate(&db).expect("to 36");
    Migrations::migrate(&db).expect("idempotent");
    assert_eq!(
        db.query("SELECT COUNT(*) AS n FROM mcp_people", &[]).expect("q")[0].int("n"),
        0
    );
}

#[test]
fn security_database_path_besides_and_v2_schema_with_failed_slots_view() {
    assert_eq!(
        SecurityDatabase::path_besides("/var/lib/ms/root.sqlite3"),
        Path::new("/var/lib/ms/security.sqlite3")
    );
    assert_eq!(
        SecurityDatabase::path_besides("root.sqlite3"),
        Path::new("security.sqlite3")
    );

    let dir = tempfile::tempdir().expect("tempdir");
    let sec_path = SecurityDatabase::path_besides(dir.path().join("root.sqlite3"));
    let sec = SecurityDatabase::open(&sec_path).expect("open security db");
    SecurityDatabase::migrate(&sec).expect("idempotent migrate");

    assert_eq!(
        sec.query("SELECT MAX(version) AS v FROM schema_version", &[])
            .expect("v")[0]
            .int("v"),
        SecurityDatabase::LATEST
    );
    assert_eq!(
        sec.query("SELECT COUNT(*) AS n FROM schema_version", &[])
            .expect("n")[0]
            .int("n"),
        2
    );
    assert!(sec
        .query("SELECT name FROM sqlite_master WHERE name = 'machines'", &[])
        .expect("isolated")
        .is_empty());

    sec.execute(
        "INSERT INTO failed_daily (day, machine, user, address, count, last_seen) \
         VALUES ('2026-11-01', 'dgx', 'root', '1.2.3.4', 5, '2026-11-01T08:00:00Z')",
        &[],
    )
    .expect("daily");
    sec.execute(
        "INSERT INTO failed_buckets (bucket_start, machine, user, address, count, last_seen) \
         VALUES ('2026-11-01T08:00:00Z', 'dgx', 'root', '1.2.3.4', 2, '2026-11-01T08:05:00Z')",
        &[],
    )
    .expect("bucket");

    let slots = sec
        .query(
            "SELECT kind, slot, count, id FROM failed_slots ORDER BY kind",
            &[],
        )
        .expect("view");
    assert_eq!(slots.len(), 2);
    assert_eq!(slots[0].string("kind"), "buckets");
    assert!(slots[0].string("id").starts_with('b'));
    assert_eq!(slots[0].int("count"), 2);
    assert_eq!(slots[1].string("kind"), "days");
    assert!(slots[1].string("id").starts_with('f'));
    assert_eq!(slots[1].int("count"), 5);
}

#[test]
fn security_database_step_1_to_step_2_upgrade_preserves_daily_counts() {
    let db = Database::open_in_memory().expect("open");
    Migrations::run(&SecurityDatabase::steps()[..1], &db).expect("step 1");
    db.execute(
        "INSERT INTO failed_daily (day, machine, count, last_seen) \
         VALUES ('2026-10-30', 'a', 5, '2026-10-30T10:00:00Z')",
        &[],
    )
    .expect("insert daily");
    SecurityDatabase::migrate(&db).expect("step 2");
    assert_eq!(
        db.query("SELECT COUNT(*) AS n FROM failed_buckets", &[])
            .expect("buckets")[0]
            .int("n"),
        0
    );
    assert_eq!(
        db.query("SELECT SUM(count) AS n FROM failed_daily", &[])
            .expect("daily")[0]
            .int("n"),
        5
    );
}
