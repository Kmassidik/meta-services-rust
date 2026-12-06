//! `McpRequestStore` and `McpActivityStore`: idempotent MCP requests (`mcp_requests`) and `mcp:%` audit log reads.

use parking_lot::Mutex;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::sync::Arc;

use super::models::{in_immediate_tx, iso_utc, McpStoreError};

/// Action kind of an MCP request (`McpRequestKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpRequestKind {
    Create,
    Delete,
    Start,
    Stop,
}

impl McpRequestKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::Delete => "delete",
            Self::Start => "start",
            Self::Stop => "stop",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "create" => Some(Self::Create),
            "delete" => Some(Self::Delete),
            "start" => Some(Self::Start),
            "stop" => Some(Self::Stop),
            _ => None,
        }
    }
}

/// Execution state of an MCP request (`McpRequestState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpRequestState {
    Running,
    Done,
    Failed,
}

impl McpRequestState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Done => "done",
            Self::Failed => "failed",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "running" => Some(Self::Running),
            "done" => Some(Self::Done),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

/// Stored row in `mcp_requests` (`McpRequestRow`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpRequestRow {
    pub id: String,
    pub person_id: String,
    pub token_id: String,
    pub kind: McpRequestKind,
    pub params: Map<String, Value>,
    pub state: McpRequestState,
    pub command_id: Option<String>,
    pub result: Option<Map<String, Value>>,
    pub idempotency_key: Option<String>,
    pub created_at: i64,
}

/// Parameters for creating a new MCP request (`NewMcpRequest`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewMcpRequest {
    pub id: String,
    pub person_id: String,
    pub token_id: String,
    pub kind: McpRequestKind,
    pub params: Map<String, Value>,
    pub idempotency_key: Option<String>,
    pub created_at: i64,
}

/// SQLite store for the `mcp_requests` table (`McpRequestStore.swift`).
#[derive(Clone)]
pub struct McpRequestStore {
    conn: Arc<Mutex<Connection>>,
}

impl McpRequestStore {
    /// Wraps a shared SQLite connection (`root.sqlite3`).
    pub fn from_conn(conn: Arc<Mutex<Connection>>) -> Self {
        Self { conn }
    }

    /// Alias for `from_conn`.
    pub fn new(conn: Arc<Mutex<Connection>>) -> Self {
        Self::from_conn(conn)
    }

    /// Inserts a request inside `BEGIN IMMEDIATE`. If `(person_id, idempotency_key)` already exists,
    /// returns `(existing_row, false)` without writing a duplicate.
    pub fn create(&self, item: &NewMcpRequest) -> Result<(McpRequestRow, bool), McpStoreError> {
        let guard = self.conn.lock();
        in_immediate_tx(&guard, |conn| {
            if let Some(existing) = item
                .idempotency_key
                .as_deref()
                .map(|k| query_by_idempotency(conn, &item.person_id, k))
                .transpose()?
                .flatten()
            {
                return Ok((existing, false));
            }
            let params_json = encode_json_map(&item.params);
            conn.execute(
                "INSERT INTO mcp_requests
                 (id, person_id, token_id, kind, params_json, state, idempotency_key, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, 'running', ?6, ?7)",
                params![
                    item.id,
                    item.person_id,
                    item.token_id,
                    item.kind.as_str(),
                    params_json,
                    item.idempotency_key,
                    item.created_at,
                ],
            )?;
            let stored = query_by_id(conn, &item.id)?.ok_or_else(|| {
                McpStoreError::InvalidJson("inserted request could not be decoded".to_string())
            })?;
            Ok((stored, true))
        })
    }

    /// Fetches a request by ID.
    pub fn get(&self, id: &str) -> Result<Option<McpRequestRow>, McpStoreError> {
        let conn = self.conn.lock();
        query_by_id(&conn, id).map_err(McpStoreError::from)
    }

    /// Looks up a request by `(person_id, idempotency_key)`.
    pub fn by_idempotency_key(
        &self,
        person_id: &str,
        idempotency_key: &str,
    ) -> Result<Option<McpRequestRow>, McpStoreError> {
        let conn = self.conn.lock();
        query_by_idempotency(&conn, person_id, idempotency_key).map_err(McpStoreError::from)
    }

    /// Alias matching Swift `find(person:idempotencyKey:)`.
    pub fn find(
        &self,
        person_id: &str,
        idempotency_key: &str,
    ) -> Result<Option<McpRequestRow>, McpStoreError> {
        self.by_idempotency_key(person_id, idempotency_key)
    }

    /// Lists running requests of `person_id`, oldest first (`ORDER BY created_at, rowid`).
    pub fn unfinished(&self, person_id: &str) -> Result<Vec<McpRequestRow>, McpStoreError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT id, person_id, token_id, kind, params_json, state, command_id, result_json, idempotency_key, created_at
             FROM mcp_requests WHERE person_id = ?1 AND state = 'running' ORDER BY created_at, rowid",
        )?;
        let rows = stmt.query(params![person_id])?;
        let out = collect_requests(rows);
        out
    }

    /// Lists create requests of `person_id` in `'running'` or `'done'` that still contain `ssh_public_key` in `params_json`.
    pub fn with_public_key(&self, person_id: &str) -> Result<Vec<McpRequestRow>, McpStoreError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT id, person_id, token_id, kind, params_json, state, command_id, result_json, idempotency_key, created_at
             FROM mcp_requests
             WHERE person_id = ?1 AND kind = 'create' AND state IN ('running', 'done')
               AND params_json LIKE '%ssh_public_key%'",
        )?;
        let rows = stmt.query(params![person_id])?;
        let out = collect_requests(rows);
        out
    }

    /// Replaces `params_json` (for example after handing an SSH public key to the VM).
    pub fn set_params(&self, id: &str, params_map: &Map<String, Value>) -> Result<bool, McpStoreError> {
        let conn = self.conn.lock();
        let changed = conn.execute(
            "UPDATE mcp_requests SET params_json = ?1 WHERE id = ?2",
            params![encode_json_map(params_map), id],
        )?;
        Ok(changed > 0)
    }

    /// Sets `command_id` on a request.
    pub fn set_command(&self, id: &str, command_id: &str) -> Result<bool, McpStoreError> {
        let conn = self.conn.lock();
        let changed = conn.execute(
            "UPDATE mcp_requests SET command_id = ?1 WHERE id = ?2",
            params![command_id, id],
        )?;
        Ok(changed > 0)
    }

    /// Settles a running request once (`state = Done` or `Failed`); already settled requests keep their first outcome (`settle` / `finish`).
    pub fn settle(
        &self,
        id: &str,
        state: McpRequestState,
        result: &Map<String, Value>,
    ) -> Result<bool, McpStoreError> {
        let conn = self.conn.lock();
        let changed = conn.execute(
            "UPDATE mcp_requests SET state = ?1, result_json = ?2 WHERE id = ?3 AND state = 'running'",
            params![state.as_str(), encode_json_map(result), id],
        )?;
        Ok(changed > 0)
    }

    /// Alias matching Swift `finish`.
    pub fn finish(
        &self,
        id: &str,
        state: McpRequestState,
        result: &Map<String, Value>,
    ) -> Result<bool, McpStoreError> {
        self.settle(id, state, result)
    }
}

/// Audit entry returned by `McpActivityStore` (`AuditEntry` in Swift).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpAuditEntry {
    pub id: i64,
    pub ts: String,
    pub actor: String,
    pub action: String,
    pub target: Option<String>,
    pub detail: String,
}

/// Read-only view over `audit_log` rows written for MCP tokens (`actor LIKE 'mcp:%'`).
#[derive(Clone)]
pub struct McpActivityStore {
    conn: Arc<Mutex<Connection>>,
}

impl McpActivityStore {
    /// Maximum rows returned per page (`McpActivityStore.maxPage`).
    pub const MAX_PAGE: usize = 200;

    /// Wraps a shared SQLite connection (`root.sqlite3`).
    pub fn from_conn(conn: Arc<Mutex<Connection>>) -> Self {
        Self { conn }
    }

    /// Alias for `from_conn`.
    pub fn new(conn: Arc<Mutex<Connection>>) -> Self {
        Self::from_conn(conn)
    }

    /// Returns recent `mcp:%` audit rows newest first (`ORDER BY id DESC LIMIT ?`).
    pub fn recent(&self, limit: usize) -> Result<Vec<McpAuditEntry>, McpStoreError> {
        let size = limit.clamp(1, Self::MAX_PAGE) as i64;
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT id, ts, actor, action, target, detail
             FROM audit_log WHERE actor LIKE 'mcp:%' ORDER BY id DESC LIMIT ?1",
        )?;
        let rows = stmt
            .query_map(params![size], |row| {
                let ts_secs: i64 = row.get("ts")?;
                Ok(McpAuditEntry {
                    id: row.get("id")?,
                    ts: iso_utc(ts_secs),
                    actor: row.get("actor")?,
                    action: row.get("action")?,
                    target: row.get("target")?,
                    detail: row.get("detail")?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}

fn encode_json_map(map: &Map<String, Value>) -> String {
    let mut sorted = std::collections::BTreeMap::new();
    for (k, v) in map {
        sorted.insert(k.as_str(), v);
    }
    serde_json::to_string(&sorted).unwrap_or_else(|_| "{}".to_string())
}

fn decode_json_map(text: &str) -> Option<Map<String, Value>> {
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(text) else {
        return None;
    };
    Some(map)
}

fn query_by_id(conn: &Connection, id: &str) -> rusqlite::Result<Option<McpRequestRow>> {
    let row = conn
        .query_row(
            "SELECT id, person_id, token_id, kind, params_json, state, command_id, result_json, idempotency_key, created_at
             FROM mcp_requests WHERE id = ?1",
            params![id],
            parse_request_row,
        )
        .optional()?;
    Ok(row.flatten())
}

fn query_by_idempotency(
    conn: &Connection,
    person_id: &str,
    idempotency_key: &str,
) -> rusqlite::Result<Option<McpRequestRow>> {
    let row = conn
        .query_row(
            "SELECT id, person_id, token_id, kind, params_json, state, command_id, result_json, idempotency_key, created_at
             FROM mcp_requests WHERE person_id = ?1 AND idempotency_key = ?2",
            params![person_id, idempotency_key],
            parse_request_row,
        )
        .optional()?;
    Ok(row.flatten())
}

fn collect_requests(mut rows: rusqlite::Rows<'_>) -> Result<Vec<McpRequestRow>, McpStoreError> {
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        if let Some(parsed) = parse_request_row(row)? {
            out.push(parsed);
        }
    }
    Ok(out)
}

fn parse_request_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Option<McpRequestRow>> {
    let kind_raw: String = row.get("kind")?;
    let state_raw: String = row.get("state")?;
    let (Some(kind), Some(state)) =
        (McpRequestKind::parse(&kind_raw), McpRequestState::parse(&state_raw))
    else {
        return Ok(None);
    };
    let params_json: String = row.get("params_json")?;
    let result_json: Option<String> = row.get("result_json")?;
    Ok(Some(McpRequestRow {
        id: row.get("id")?,
        person_id: row.get("person_id")?,
        token_id: row.get("token_id")?,
        kind,
        params: decode_json_map(&params_json).unwrap_or_default(),
        state,
        command_id: row.get("command_id")?,
        result: result_json.as_deref().and_then(decode_json_map),
        idempotency_key: row.get("idempotency_key")?,
        created_at: row.get("created_at")?,
    }))
}
