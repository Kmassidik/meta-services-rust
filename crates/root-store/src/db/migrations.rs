//! Numbered schema steps for `root.sqlite3` (`Migrations.swift`, v36 across 35 steps; step 15 skipped).
//!
//! Each step runs once, in order, inside its own `BEGIN IMMEDIATE` transaction and inserts one row into
//! `schema_version (version INTEGER NOT NULL)`.

use crate::db::{Database, DatabaseError, SqlValue};

/// A single numbered migration step `(version, sql)`.
#[derive(Debug, Clone, Copy)]
pub struct MigrationStep {
    pub version: i64,
    pub sql: &'static str,
}

const fn step(version: i64, sql: &'static str) -> MigrationStep {
    MigrationStep { version, sql }
}

/// Schema migration runner for `root.sqlite3` (and shared runner for `SecurityDatabase`).
pub struct Migrations;

const STEPS: &[MigrationStep] = &[
    step(1, r#"
        CREATE TABLE machines (
          id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE, ip TEXT,
          os TEXT, arch TEXT, cpu_cores INTEGER, ram_total_mb INTEGER, disk_total_gb INTEGER,
          free_ram_mb INTEGER, free_disk_gb INTEGER,
          gpu_json TEXT NOT NULL DEFAULT '[]', capabilities_json TEXT NOT NULL DEFAULT '{}',
          agent_version TEXT, bundle_version TEXT,
          token_hash TEXT NOT NULL UNIQUE, enrolled_at INTEGER NOT NULL, last_seen INTEGER
        );
        CREATE TABLE workloads (
          id TEXT NOT NULL, machine_id TEXT NOT NULL REFERENCES machines(id) ON DELETE CASCADE,
          name TEXT NOT NULL, kind TEXT NOT NULL, state TEXT NOT NULL,
          cpu INTEGER NOT NULL, ram_mb INTEGER NOT NULL, disk_gb INTEGER NOT NULL,
          gpu_mode TEXT NOT NULL, address TEXT, bundle_version TEXT, updated_at INTEGER NOT NULL,
          PRIMARY KEY (machine_id, id)
        );
        CREATE TABLE commands (
          id TEXT PRIMARY KEY, machine_id TEXT NOT NULL REFERENCES machines(id) ON DELETE CASCADE,
          workload_id TEXT, type TEXT NOT NULL, params_json TEXT NOT NULL DEFAULT '{}',
          state TEXT NOT NULL, result_json TEXT, actor TEXT NOT NULL,
          created_at INTEGER NOT NULL, finished_at INTEGER
        );
        CREATE TABLE audit_log (
          id INTEGER PRIMARY KEY AUTOINCREMENT, ts INTEGER NOT NULL, actor TEXT NOT NULL,
          action TEXT NOT NULL, target TEXT, detail TEXT NOT NULL DEFAULT '{}'
        );
        CREATE TRIGGER audit_no_update BEFORE UPDATE ON audit_log BEGIN SELECT RAISE(ABORT, 'audit log is append only'); END;
        CREATE TRIGGER audit_no_delete BEFORE DELETE ON audit_log BEGIN SELECT RAISE(ABORT, 'audit log is append only'); END;
        CREATE TABLE enrollments (
          id INTEGER PRIMARY KEY AUTOINCREMENT, token_hash TEXT NOT NULL UNIQUE, machine_name TEXT NOT NULL,
          created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL, used_at INTEGER
        );
        CREATE TABLE sessions (
          token_hash TEXT PRIMARY KEY, email TEXT NOT NULL, csrf_token TEXT NOT NULL,
          created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL
        );
        CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
    "#),
    step(2, r#"
        CREATE TABLE scan_runs (
          id INTEGER PRIMARY KEY AUTOINCREMENT, actor TEXT NOT NULL, subnet TEXT NOT NULL,
          state TEXT NOT NULL, sources_json TEXT NOT NULL DEFAULT '{}',
          started_at INTEGER NOT NULL, finished_at INTEGER
        );
        CREATE TABLE scan_results (
          id INTEGER PRIMARY KEY AUTOINCREMENT, run_id INTEGER NOT NULL REFERENCES scan_runs(id) ON DELETE CASCADE,
          ip TEXT NOT NULL, mac TEXT, hostname TEXT, vendor TEXT, seen_by TEXT NOT NULL, agent_port_open INTEGER NOT NULL DEFAULT 0,
          UNIQUE (run_id, ip)
        );
    "#),
    step(3, "ALTER TABLE enrollments ADD COLUMN expected_ip TEXT;"),
    step(4, r#"
        ALTER TABLE machines ADD COLUMN command_token_sealed TEXT;
        ALTER TABLE machines ADD COLUMN agent_port INTEGER NOT NULL DEFAULT 9101;
        CREATE INDEX commands_by_state ON commands (state);
    "#),
    step(5, r#"
        CREATE TABLE bundles (
          version TEXT NOT NULL, platform TEXT NOT NULL, sha256 TEXT NOT NULL, size INTEGER NOT NULL, file TEXT NOT NULL, added_at INTEGER NOT NULL,
          PRIMARY KEY (version, platform)
        );
        CREATE TABLE bundle_pins (id INTEGER PRIMARY KEY AUTOINCREMENT, version TEXT NOT NULL, pinned_at INTEGER NOT NULL, actor TEXT NOT NULL);
        CREATE TABLE chat_access (target TEXT PRIMARY KEY, key_sealed TEXT NOT NULL, port INTEGER NOT NULL, updated_at INTEGER NOT NULL);
    "#),
    step(6, r#"
        CREATE TABLE brain_capabilities (token_hash TEXT PRIMARY KEY, machine TEXT NOT NULL, workload TEXT, expires_at INTEGER NOT NULL);
        CREATE TABLE brain_usage (
          machine TEXT NOT NULL, workload TEXT NOT NULL, requests INTEGER NOT NULL, prompt_tokens INTEGER NOT NULL, completion_tokens INTEGER NOT NULL,
          updated_at INTEGER NOT NULL, PRIMARY KEY (machine, workload)
        );
    "#),
    step(7, "ALTER TABLE machines ADD COLUMN problems_json TEXT NOT NULL DEFAULT '[]';"),
    step(8, "DROP TABLE IF EXISTS sessions;"),
    step(9, r#"
        CREATE TABLE admin (id INTEGER PRIMARY KEY CHECK (id = 1), username TEXT NOT NULL, salt TEXT NOT NULL, hash TEXT NOT NULL, iterations INTEGER NOT NULL);
        CREATE TABLE sessions (token_hash TEXT PRIMARY KEY, username TEXT NOT NULL, csrf_token TEXT NOT NULL, created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL);
    "#),
    step(10, "CREATE TABLE local_agents (machine TEXT PRIMARY KEY, binary TEXT NOT NULL, arguments_json TEXT NOT NULL, log_path TEXT NOT NULL, port INTEGER NOT NULL);"),
    step(11, "CREATE TABLE machine_settings (machine TEXT PRIMARY KEY, settings_json TEXT NOT NULL);"),
    step(12, "CREATE TABLE remote_keys (name TEXT PRIMARY KEY, public_key TEXT NOT NULL, private_sealed TEXT NOT NULL, created_at INTEGER NOT NULL);"),
    step(13, r#"
        CREATE TABLE remote_machines (
          machine TEXT PRIMARY KEY, host TEXT NOT NULL, ssh_port INTEGER NOT NULL, ssh_user TEXT NOT NULL, fingerprint TEXT NOT NULL,
          level TEXT NOT NULL, box TEXT NOT NULL, ssh_dir TEXT NOT NULL, agent_port INTEGER NOT NULL, engine TEXT NOT NULL,
          key_name TEXT, key_file TEXT, key_marker TEXT, key_file_created INTEGER NOT NULL DEFAULT 0, ssh_dir_created INTEGER NOT NULL DEFAULT 0,
          created_at INTEGER NOT NULL
        );
    "#),
    step(14, "DROP TABLE IF EXISTS scan_results; DROP TABLE IF EXISTS scan_runs;"),
    // Step 15 intentionally skipped in Swift Migrations.swift.
    step(16, "DROP TABLE IF EXISTS local_agents;"),
    step(17, "ALTER TABLE machines ADD COLUMN engine_json TEXT;"),
    step(18, "ALTER TABLE workloads ADD COLUMN stopped_reason_json TEXT; ALTER TABLE workloads ADD COLUMN init_mode TEXT;"),
    step(19, "ALTER TABLE machines ADD COLUMN agent_build TEXT;"),
    step(20, r#"
        CREATE TABLE workload_ssh_keys (
          id TEXT PRIMARY KEY, workload_id TEXT NOT NULL, machine_id TEXT NOT NULL, key_type TEXT NOT NULL, blob TEXT NOT NULL,
          comment TEXT NOT NULL, fingerprint TEXT NOT NULL, added_at INTEGER NOT NULL
        );
        CREATE UNIQUE INDEX workload_ssh_keys_blob ON workload_ssh_keys (machine_id, workload_id, blob);
        CREATE TABLE workload_ssh_state (
          workload_id TEXT NOT NULL, machine_id TEXT NOT NULL, revision INTEGER NOT NULL DEFAULT 0, applied INTEGER NOT NULL DEFAULT 0, sshd TEXT,
          PRIMARY KEY (machine_id, workload_id)
        );
    "#),
    step(21, r#"
        ALTER TABLE workload_ssh_state ADD COLUMN sshd_state TEXT NOT NULL DEFAULT 'idle';
        ALTER TABLE workload_ssh_state ADD COLUMN sshd_message TEXT;
        ALTER TABLE workload_ssh_state ADD COLUMN sshd_since INTEGER;
    "#),
    step(22, r#"
        CREATE TABLE workload_app_state (
          machine_id TEXT NOT NULL, workload_id TEXT NOT NULL, app TEXT NOT NULL, state TEXT NOT NULL DEFAULT 'none', message TEXT, version TEXT, installer_sha256 TEXT,
          log_tail_json TEXT NOT NULL DEFAULT '[]', started_at INTEGER, updated_at INTEGER NOT NULL,
          PRIMARY KEY (machine_id, workload_id)
        );
    "#),
    step(23, r#"
        CREATE TABLE workload_gpu_booking (
          machine_id TEXT NOT NULL, workload_id TEXT NOT NULL, gpu_memory_gb INTEGER NOT NULL, created_at INTEGER NOT NULL,
          PRIMARY KEY (machine_id, workload_id)
        );
        ALTER TABLE workloads ADD COLUMN gpu_memory_gb INTEGER;
    "#),
    step(24, "ALTER TABLE machines ADD COLUMN cpu_model TEXT;"),
    step(25, "ALTER TABLE machines ADD COLUMN sandbox_json TEXT;"),
    step(26, r#"
        CREATE TABLE teams (
          id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE, created_at INTEGER NOT NULL,
          max_running INTEGER NOT NULL, max_vcpu INTEGER NOT NULL, max_ram_mb INTEGER NOT NULL, max_sandboxes_per_hour INTEGER NOT NULL
        );
        CREATE TABLE api_keys (
          id TEXT PRIMARY KEY, team TEXT NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
          prefix TEXT NOT NULL UNIQUE, secret_hash TEXT NOT NULL,
          created_at INTEGER NOT NULL, last_used_at INTEGER, revoked_at INTEGER
        );
        CREATE INDEX api_keys_by_team ON api_keys (team);
        CREATE TABLE sandboxes (
          id TEXT PRIMARY KEY, team TEXT NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
          machine TEXT NOT NULL, state TEXT NOT NULL, template TEXT NOT NULL,
          vcpu INTEGER NOT NULL, ram_mb INTEGER NOT NULL, disk_mb INTEGER NOT NULL,
          created_at INTEGER NOT NULL, end_at INTEGER NOT NULL, ended_at INTEGER, ended_reason TEXT
        );
        CREATE INDEX sandboxes_by_team_state ON sandboxes (team, state);
        CREATE INDEX sandboxes_by_team_created ON sandboxes (team, created_at);
        CREATE INDEX sandboxes_by_machine_state ON sandboxes (machine, state);
        CREATE TABLE sandbox_usage (
          id INTEGER PRIMARY KEY AUTOINCREMENT,
          team TEXT NOT NULL, sandbox TEXT NOT NULL,
          started_at INTEGER NOT NULL, ended_at INTEGER NOT NULL,
          seconds INTEGER NOT NULL, vcpu_seconds INTEGER NOT NULL, ram_mb_seconds INTEGER NOT NULL
        );
        CREATE INDEX sandbox_usage_by_team ON sandbox_usage (team, ended_at);
    "#),
    step(27, r#"
        CREATE TABLE sandbox_ports (
          sandbox TEXT NOT NULL REFERENCES sandboxes(id) ON DELETE CASCADE,
          port INTEGER NOT NULL CHECK (port BETWEEN 1 AND 65535),
          label TEXT NOT NULL UNIQUE,
          created_at INTEGER NOT NULL,
          PRIMARY KEY (sandbox, port)
        );
        CREATE INDEX sandbox_ports_by_sandbox ON sandbox_ports (sandbox);
    "#),
    step(28, "ALTER TABLE machines ADD COLUMN hardware_json TEXT;"),
    step(29, r#"
        CREATE TABLE api_tokens (
          id TEXT PRIMARY KEY, name TEXT NOT NULL, prefix TEXT NOT NULL, token_hash TEXT NOT NULL UNIQUE,
          scopes_json TEXT NOT NULL, quotas_json TEXT NOT NULL, auto_approve INTEGER NOT NULL DEFAULT 0,
          created_by TEXT NOT NULL, created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL, last_used_at INTEGER, revoked_at INTEGER
        );
        CREATE TABLE token_workloads (
          id INTEGER PRIMARY KEY AUTOINCREMENT,
          token_id TEXT NOT NULL REFERENCES api_tokens(id), machine_id TEXT NOT NULL, workload_id TEXT,
          request_id TEXT NOT NULL, command_id TEXT, idempotency_key TEXT,
          vcpu INTEGER NOT NULL, ram_mb INTEGER NOT NULL, disk_gb INTEGER NOT NULL,
          created_at INTEGER NOT NULL, deleted_at INTEGER
        );
        CREATE INDEX token_workloads_by_token ON token_workloads (token_id, deleted_at);
        CREATE UNIQUE INDEX token_workloads_by_workload ON token_workloads (machine_id, workload_id) WHERE workload_id IS NOT NULL;
        CREATE TABLE mcp_requests (
          id TEXT PRIMARY KEY, token_id TEXT NOT NULL REFERENCES api_tokens(id), kind TEXT NOT NULL, params_json TEXT NOT NULL,
          state TEXT NOT NULL, command_id TEXT, result_json TEXT, idempotency_key TEXT,
          created_at INTEGER NOT NULL, decided_by TEXT, decided_at INTEGER, expires_at INTEGER NOT NULL
        );
        CREATE INDEX mcp_requests_by_state ON mcp_requests (state, created_at);
        CREATE UNIQUE INDEX mcp_requests_by_key ON mcp_requests (token_id, idempotency_key) WHERE idempotency_key IS NOT NULL;
    "#),
    step(30, r#"
        CREATE TABLE mcp_people (
          id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE, scopes_json TEXT NOT NULL, quotas_json TEXT NOT NULL, created_at INTEGER NOT NULL, disabled_at INTEGER
        );
        INSERT INTO mcp_people (id, name, scopes_json, quotas_json, created_at)
          SELECT 'mp-' || t.id, t.name, t.scopes_json, t.quotas_json, t.created_at FROM api_tokens t
          WHERE t.rowid = (SELECT MAX(o.rowid) FROM api_tokens o WHERE o.name = t.name);
        ALTER TABLE api_tokens ADD COLUMN person_id TEXT NOT NULL DEFAULT '';
        UPDATE api_tokens SET person_id = (SELECT 'mp-' || t.id FROM api_tokens t
          WHERE t.name = api_tokens.name AND t.rowid = (SELECT MAX(o.rowid) FROM api_tokens o WHERE o.name = t.name));
        ALTER TABLE api_tokens ADD COLUMN client_name TEXT;
        ALTER TABLE api_tokens ADD COLUMN client_version TEXT;
        ALTER TABLE api_tokens DROP COLUMN quotas_json;
        ALTER TABLE api_tokens DROP COLUMN auto_approve;
        CREATE INDEX api_tokens_by_person ON api_tokens (person_id);
        ALTER TABLE token_workloads ADD COLUMN person_id TEXT NOT NULL DEFAULT '';
        UPDATE token_workloads SET person_id = (SELECT person_id FROM api_tokens WHERE api_tokens.id = token_workloads.token_id);
        DROP INDEX token_workloads_by_token;
        CREATE INDEX token_workloads_by_person ON token_workloads (person_id, deleted_at);
        ALTER TABLE mcp_requests ADD COLUMN person_id TEXT NOT NULL DEFAULT '';
        UPDATE mcp_requests SET person_id = (SELECT person_id FROM api_tokens WHERE api_tokens.id = mcp_requests.token_id);
        UPDATE mcp_requests SET state = 'failed', result_json = '{"message":"Approvals were removed, so this request was never run."}'
          WHERE state IN ('pending_approval', 'approved', 'denied', 'expired');
        DROP INDEX mcp_requests_by_key;
        CREATE UNIQUE INDEX mcp_requests_by_person_key ON mcp_requests (person_id, idempotency_key) WHERE idempotency_key IS NOT NULL;
        ALTER TABLE mcp_requests DROP COLUMN decided_by;
        ALTER TABLE mcp_requests DROP COLUMN decided_at;
        ALTER TABLE mcp_requests DROP COLUMN expires_at;
        CREATE TABLE vm_origin (
          id INTEGER PRIMARY KEY AUTOINCREMENT, machine_id TEXT NOT NULL, workload_id TEXT NOT NULL, kind TEXT NOT NULL, actor TEXT NOT NULL,
          person_id TEXT, person_name TEXT, token_id TEXT, token_prefix TEXT, client_name TEXT, client_version TEXT, source_ip TEXT, request_id TEXT,
          created_at INTEGER, backfilled INTEGER NOT NULL DEFAULT 0, deleted_at INTEGER, deleted_by TEXT, seal TEXT NOT NULL
        );
        CREATE INDEX vm_origin_by_vm ON vm_origin (machine_id, workload_id);
        CREATE TRIGGER vm_origin_no_delete BEFORE DELETE ON vm_origin BEGIN SELECT RAISE(ABORT, 'vm_origin is append only'); END;
        CREATE TRIGGER vm_origin_only_deletion BEFORE UPDATE ON vm_origin
          WHEN OLD.deleted_at IS NOT NULL OR NEW.id IS NOT OLD.id OR NEW.machine_id IS NOT OLD.machine_id OR NEW.workload_id IS NOT OLD.workload_id
            OR NEW.kind IS NOT OLD.kind OR NEW.actor IS NOT OLD.actor OR NEW.person_id IS NOT OLD.person_id OR NEW.person_name IS NOT OLD.person_name
            OR NEW.token_id IS NOT OLD.token_id OR NEW.token_prefix IS NOT OLD.token_prefix OR NEW.client_name IS NOT OLD.client_name
            OR NEW.client_version IS NOT OLD.client_version OR NEW.source_ip IS NOT OLD.source_ip OR NEW.request_id IS NOT OLD.request_id
            OR NEW.created_at IS NOT OLD.created_at OR NEW.backfilled IS NOT OLD.backfilled OR NEW.seal IS NOT OLD.seal
          BEGIN SELECT RAISE(ABORT, 'vm_origin is append only'); END;
    "#),
    step(31, r#"
        ALTER TABLE commands ADD COLUMN step TEXT;
        ALTER TABLE commands ADD COLUMN step_at INTEGER;
        CREATE TABLE notifications (
          id INTEGER PRIMARY KEY AUTOINCREMENT, user TEXT NOT NULL, kind TEXT NOT NULL, title TEXT NOT NULL, detail TEXT NOT NULL,
          command_id TEXT NOT NULL UNIQUE, machine_id TEXT NOT NULL, workload_id TEXT, created_at INTEGER NOT NULL, read_at INTEGER
        );
        CREATE INDEX notifications_by_user ON notifications (user, created_at DESC, id DESC);
    "#),
    step(32, r#"
        CREATE TABLE latency_samples (
          machine_id TEXT NOT NULL, at INTEGER NOT NULL, millis INTEGER,
          PRIMARY KEY (machine_id, at)
        );
        CREATE INDEX latency_samples_by_time ON latency_samples (at);
    "#),
    step(33, r#"
        CREATE TABLE net_minutes (
          machine_id TEXT NOT NULL, minute INTEGER NOT NULL, in_bytes REAL NOT NULL, out_bytes REAL NOT NULL,
          in_peak_bps REAL NOT NULL, out_peak_bps REAL NOT NULL, samples INTEGER NOT NULL,
          PRIMARY KEY (machine_id, minute)
        );
        CREATE INDEX net_minutes_by_minute ON net_minutes (minute);
    "#),
    step(34, r#"
        CREATE TABLE office_minutes (
          wan_index INTEGER NOT NULL, minute INTEGER NOT NULL, in_bytes REAL NOT NULL, out_bytes REAL NOT NULL,
          in_peak_bps REAL NOT NULL, out_peak_bps REAL NOT NULL, samples INTEGER NOT NULL,
          PRIMARY KEY (wan_index, minute)
        );
        CREATE INDEX office_minutes_by_minute ON office_minutes (minute);
    "#),
    step(35, r#"
        CREATE TABLE security_notified (
          machine TEXT NOT NULL, notify_key TEXT NOT NULL, day TEXT NOT NULL,
          PRIMARY KEY (machine, notify_key, day)
        );
    "#),
    step(36, "DROP TABLE IF EXISTS scan_results; DROP TABLE IF EXISTS scan_runs;"),
    step(37, r#"
        CREATE TABLE audit_runs (
          id INTEGER PRIMARY KEY AUTOINCREMENT,
          started_at INTEGER NOT NULL,
          finished_at INTEGER
        );
        CREATE TABLE audit_findings (
          id INTEGER PRIMARY KEY AUTOINCREMENT,
          run_id INTEGER NOT NULL REFERENCES audit_runs(id) ON DELETE CASCADE,
          machine TEXT NOT NULL,
          check_name TEXT NOT NULL,
          status TEXT NOT NULL CHECK (status IN ('ok','warn','fail','error')),
          detail TEXT NOT NULL
        );
        CREATE UNIQUE INDEX audit_findings_unique ON audit_findings (run_id, machine, check_name);
        CREATE INDEX audit_findings_by_run ON audit_findings (run_id);
    "#),
];

impl Migrations {
    /// Latest schema version in `root.sqlite3` (`37`).
    pub const LATEST: i64 = 37;

    /// Total number of migration steps (`35`, because step 15 was skipped).
    pub const STEP_COUNT: usize = STEPS.len();

    /// Returns all numbered migration steps for `root.sqlite3`.
    pub fn steps() -> &'static [MigrationStep] {
        STEPS
    }

    /// Runs all pending `root.sqlite3` migrations on `database`.
    pub fn migrate(database: &Database) -> Result<(), DatabaseError> {
        Self::run(STEPS, database)
    }

    /// Runs all pending `root.sqlite3` migrations up to and including `max_version` (useful in upgrade tests).
    pub fn migrate_up_to(database: &Database, max_version: i64) -> Result<(), DatabaseError> {
        let prefix_len = STEPS.partition_point(|s| s.version <= max_version);
        Self::run(&STEPS[..prefix_len], database)
    }

    /// Runs any `steps` whose `version > COALESCE(MAX(version), 0)`, each in its own `BEGIN IMMEDIATE` transaction.
    pub fn run(steps: &[MigrationStep], database: &Database) -> Result<(), DatabaseError> {
        database.exec("CREATE TABLE IF NOT EXISTS schema_version (version INTEGER NOT NULL)")?;
        let current = database
            .query("SELECT COALESCE(MAX(version), 0) AS version FROM schema_version", &[])?
            .first()
            .map(|r| r.int("version"))
            .unwrap_or(0);
        for item in steps.iter().filter(|s| s.version > current) {
            database.transaction(|conn| {
                conn.execute_batch(item.sql)?;
                conn.execute("INSERT INTO schema_version (version) VALUES (?)", [SqlValue::Int(item.version)])?;
                Ok(())
            })?;
        }
        Ok(())
    }
}
