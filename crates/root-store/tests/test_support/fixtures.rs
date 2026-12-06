//! Exact production v36 `root.sqlite3` schema fixture for isolated Part 2 store testing.

use parking_lot::Mutex;
use rusqlite::Connection;
use std::sync::Arc;

/// Exact production v36 DDL matching `Migrations.swift` steps 1..=36.
pub const ROOT_V36_DDL: &str = "
PRAGMA foreign_keys = ON;

CREATE TABLE schema_version (version INTEGER NOT NULL);
INSERT INTO schema_version (version) VALUES (36);

CREATE TABLE machines (
  id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE, ip TEXT,
  os TEXT, arch TEXT, cpu_cores INTEGER, ram_total_mb INTEGER, disk_total_gb INTEGER,
  free_ram_mb INTEGER, free_disk_gb INTEGER,
  gpu_json TEXT NOT NULL DEFAULT '[]', capabilities_json TEXT NOT NULL DEFAULT '{}',
  agent_version TEXT, bundle_version TEXT,
  token_hash TEXT NOT NULL UNIQUE, enrolled_at INTEGER NOT NULL, last_seen INTEGER,
  command_token_sealed TEXT, agent_port INTEGER NOT NULL DEFAULT 9101,
  problems_json TEXT NOT NULL DEFAULT '[]', engine_json TEXT, agent_build TEXT,
  cpu_model TEXT, sandbox_json TEXT, hardware_json TEXT
);

CREATE TABLE workloads (
  id TEXT NOT NULL, machine_id TEXT NOT NULL REFERENCES machines(id) ON DELETE CASCADE,
  name TEXT NOT NULL, kind TEXT NOT NULL, state TEXT NOT NULL,
  cpu INTEGER NOT NULL, ram_mb INTEGER NOT NULL, disk_gb INTEGER NOT NULL,
  gpu_mode TEXT NOT NULL, address TEXT, bundle_version TEXT, updated_at INTEGER NOT NULL,
  stopped_reason_json TEXT, init_mode TEXT, gpu_memory_gb INTEGER,
  PRIMARY KEY (machine_id, id)
);

CREATE TABLE commands (
  id TEXT PRIMARY KEY, machine_id TEXT NOT NULL REFERENCES machines(id) ON DELETE CASCADE,
  workload_id TEXT, type TEXT NOT NULL, params_json TEXT NOT NULL DEFAULT '{}',
  state TEXT NOT NULL, result_json TEXT, actor TEXT NOT NULL,
  created_at INTEGER NOT NULL, finished_at INTEGER, step TEXT, step_at INTEGER
);
CREATE INDEX commands_by_state ON commands (state);

CREATE TABLE audit_log (
  id INTEGER PRIMARY KEY AUTOINCREMENT, ts INTEGER NOT NULL, actor TEXT NOT NULL,
  action TEXT NOT NULL, target TEXT, detail TEXT NOT NULL DEFAULT '{}'
);
CREATE TRIGGER audit_no_update BEFORE UPDATE ON audit_log BEGIN SELECT RAISE(ABORT, 'audit log is append only'); END;
CREATE TRIGGER audit_no_delete BEFORE DELETE ON audit_log BEGIN SELECT RAISE(ABORT, 'audit log is append only'); END;

CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);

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

CREATE TABLE sandbox_ports (
  sandbox TEXT NOT NULL REFERENCES sandboxes(id) ON DELETE CASCADE,
  port INTEGER NOT NULL CHECK (port BETWEEN 1 AND 65535),
  label TEXT NOT NULL UNIQUE,
  created_at INTEGER NOT NULL,
  PRIMARY KEY (sandbox, port)
);
CREATE INDEX sandbox_ports_by_sandbox ON sandbox_ports (sandbox);

CREATE TABLE mcp_people (
  id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE, scopes_json TEXT NOT NULL, quotas_json TEXT NOT NULL,
  created_at INTEGER NOT NULL, disabled_at INTEGER
);

CREATE TABLE api_tokens (
  id TEXT PRIMARY KEY, name TEXT NOT NULL, prefix TEXT NOT NULL, token_hash TEXT NOT NULL UNIQUE,
  scopes_json TEXT NOT NULL, created_by TEXT NOT NULL, created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL,
  last_used_at INTEGER, revoked_at INTEGER, person_id TEXT NOT NULL DEFAULT '',
  client_name TEXT, client_version TEXT
);
CREATE INDEX api_tokens_by_person ON api_tokens (person_id);

CREATE TABLE token_workloads (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  token_id TEXT NOT NULL REFERENCES api_tokens(id), machine_id TEXT NOT NULL, workload_id TEXT,
  request_id TEXT NOT NULL, command_id TEXT, idempotency_key TEXT,
  vcpu INTEGER NOT NULL, ram_mb INTEGER NOT NULL, disk_gb INTEGER NOT NULL,
  created_at INTEGER NOT NULL, deleted_at INTEGER, person_id TEXT NOT NULL DEFAULT ''
);
CREATE INDEX token_workloads_by_person ON token_workloads (person_id, deleted_at);
CREATE UNIQUE INDEX token_workloads_by_workload ON token_workloads (machine_id, workload_id) WHERE workload_id IS NOT NULL;

CREATE TABLE mcp_requests (
  id TEXT PRIMARY KEY, token_id TEXT NOT NULL REFERENCES api_tokens(id), kind TEXT NOT NULL, params_json TEXT NOT NULL,
  state TEXT NOT NULL, command_id TEXT, result_json TEXT, idempotency_key TEXT,
  created_at INTEGER NOT NULL, person_id TEXT NOT NULL DEFAULT ''
);
CREATE INDEX mcp_requests_by_state ON mcp_requests (state, created_at);
CREATE UNIQUE INDEX mcp_requests_by_person_key ON mcp_requests (person_id, idempotency_key) WHERE idempotency_key IS NOT NULL;

CREATE TABLE notifications (
  id INTEGER PRIMARY KEY AUTOINCREMENT, user TEXT NOT NULL, kind TEXT NOT NULL, title TEXT NOT NULL, detail TEXT NOT NULL,
  command_id TEXT NOT NULL UNIQUE, machine_id TEXT NOT NULL, workload_id TEXT, created_at INTEGER NOT NULL, read_at INTEGER
);
CREATE INDEX notifications_by_user ON notifications (user, created_at DESC, id DESC);

CREATE TABLE latency_samples (
  machine_id TEXT NOT NULL, at INTEGER NOT NULL, millis INTEGER,
  PRIMARY KEY (machine_id, at)
);
CREATE INDEX latency_samples_by_time ON latency_samples (at);

CREATE TABLE net_minutes (
  machine_id TEXT NOT NULL, minute INTEGER NOT NULL, in_bytes REAL NOT NULL, out_bytes REAL NOT NULL,
  in_peak_bps REAL NOT NULL, out_peak_bps REAL NOT NULL, samples INTEGER NOT NULL,
  PRIMARY KEY (machine_id, minute)
);
CREATE INDEX net_minutes_by_minute ON net_minutes (minute);

CREATE TABLE office_minutes (
  wan_index INTEGER NOT NULL, minute INTEGER NOT NULL, in_bytes REAL NOT NULL, out_bytes REAL NOT NULL,
  in_peak_bps REAL NOT NULL, out_peak_bps REAL NOT NULL, samples INTEGER NOT NULL,
  PRIMARY KEY (wan_index, minute)
);
CREATE INDEX office_minutes_by_minute ON office_minutes (minute);

CREATE TABLE security_notified (
  machine TEXT NOT NULL, notify_key TEXT NOT NULL, day TEXT NOT NULL,
  PRIMARY KEY (machine, notify_key, day)
);
";

/// Opens an in-memory `root.sqlite3` initialized to schema v36 with `PRAGMA foreign_keys = ON`.
pub fn open_root_mem() -> Arc<Mutex<Connection>> {
    let conn = Connection::open_in_memory().expect("in-memory sqlite");
    conn.execute_batch(ROOT_V36_DDL)
        .expect("v36 root schema DDL");
    Arc::new(Mutex::new(conn))
}
