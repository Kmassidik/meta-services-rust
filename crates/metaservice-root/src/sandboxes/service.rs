//! Sandbox service: E2B lifecycle, port exposure, and operator panel operations.

use crate::agent_client::{AgentCall, AgentClient};
use crate::sandboxes::auth::{
    envd_access_token, issue_port_token, port_label, SandboxApiError,
};
use axum::http::StatusCode;
use chrono::{TimeZone, Utc};
use ms_core::{Clock, SecretBox};
use root_store::sandboxes_store::{
    ApiKeyRules, ApiKeyStore, NewSandbox, SandboxEndReason, SandboxPortStore, SandboxRecord,
    SandboxShape, SandboxState, SandboxStore, SandboxStoreError, SandboxUsageStore, StoredApiKey,
    TeamLimits, TeamStore, DEFAULT_TEAM_NAME, MAX_PORT, MIN_PORT,
};
use root_store::{AuditStore, MachineStore};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

pub const DEFAULT_TIMEOUT_SECS: i64 = 300;
pub const MAX_TIMEOUT_SECS: i64 = 24 * 3_600;
pub const DEFAULT_TEMPLATE: &str = "base";
pub const DEFAULT_VCPU: i64 = 2;
pub const DEFAULT_RAM_MB: i64 = 512;
pub const DEFAULT_DISK_MB: i64 = 2_048;
pub const DEFAULT_USAGE_DAYS: i64 = 7;
pub const MAX_USAGE_DAYS: i64 = 90;

#[derive(Clone)]
pub struct SandboxService {
    pub teams: TeamStore,
    pub api_keys: ApiKeyStore,
    pub sandboxes: SandboxStore,
    pub usage: SandboxUsageStore,
    pub ports: SandboxPortStore,
    pub machines: MachineStore,
    pub audit: AuditStore,
    pub agent_client: AgentClient,
    pub secret_box: Arc<SecretBox>,
    pub clock: Arc<dyn Clock>,
    pub sandbox_domain: String,
}

impl SandboxService {
    pub fn new_id(prefix: &str) -> String {
        let bytes = ms_core::tokens::random_bytes(8);
        format!("{prefix}{}", hex::encode(bytes))
    }

    pub async fn create_sandbox(
        &self,
        key: &StoredApiKey,
        template: Option<&str>,
        timeout_secs: Option<i64>,
        vcpu: Option<i64>,
        ram_mb: Option<i64>,
        disk_mb: Option<i64>,
    ) -> Result<Value, SandboxApiError> {
        let timeout = timeout_secs.unwrap_or(DEFAULT_TIMEOUT_SECS);
        if !(1..=MAX_TIMEOUT_SECS).contains(&timeout) {
            return Err(SandboxApiError::invalid("timeout must be between 1 and 86400 seconds"));
        }
        let now = self.clock.now_secs();
        let team = self.teams.get(&key.team).map_err(|_| internal_err())?;
        let limits = team.map(|t| t.limits).unwrap_or_else(TeamLimits::standard);
        let machine = self.pick_machine();
        let id = hex::encode(ms_core::tokens::random_bytes(10));
        let shape = SandboxShape {
            vcpu: vcpu.unwrap_or(DEFAULT_VCPU).max(1),
            ram_mb: ram_mb.unwrap_or(DEFAULT_RAM_MB).max(128),
            disk_mb: disk_mb.unwrap_or(DEFAULT_DISK_MB).max(512),
        };
        let new_sbx = NewSandbox {
            id: id.clone(),
            team: key.team.clone(),
            machine: machine.clone(),
            state: SandboxState::Running,
            template: template.unwrap_or(DEFAULT_TEMPLATE).to_string(),
            shape,
            end_at: now + timeout,
        };
        let record = match self.sandboxes.create(&new_sbx, limits, now) {
            Ok(rec) => rec,
            Err(SandboxStoreError::LimitRefused(refusal)) => {
                return Err(SandboxApiError::new(
                    StatusCode::TOO_MANY_REQUESTS,
                    "limit_reached",
                    refusal.message,
                ));
            }
            Err(_) => return Err(internal_err()),
        };
        let token = envd_access_token(&self.secret_box, &id);
        let _ = self.agent_client.call(
            &machine,
            "POST",
            "/v1/sandboxes",
            AgentCall {
                body: Some(json!({
                    "id": id,
                    "template": record.template,
                    "vcpu": record.vcpu,
                    "ram_mb": record.ram_mb,
                    "disk_mb": record.disk_mb,
                    "internet": true,
                    "end_at": iso_utc(record.end_at),
                    "on_end": "kill",
                    "env_vars": {},
                    "access_token": token,
                })),
                ..AgentCall::default()
            },
        ).await;
        Ok(self.sandbox_view(&record, true))
    }

    pub fn list_team_sandboxes(&self, team: &str, limit: usize) -> Result<Value, SandboxApiError> {
        let rows = self.sandboxes.list(team, limit).map_err(|_| internal_err())?;
        let items: Vec<Value> = rows.iter().map(|r| self.sandbox_view(r, false)).collect();
        Ok(Value::Array(items))
    }

    pub fn detail(&self, team: &str, id: &str) -> Result<Value, SandboxApiError> {
        let rec = self.owned_sandbox(team, id)?;
        Ok(self.sandbox_view(&rec, false))
    }

    pub async fn remove(&self, team: &str, id: &str) -> Result<(), SandboxApiError> {
        let rec = self.owned_sandbox(team, id)?;
        let now = self.clock.now_secs();
        let _ = self.sandboxes.end(&rec.id, now, SandboxEndReason::Deleted);
        let _ = self.usage.record(
            &rec.team,
            &rec.id,
            rec.created_at,
            now,
            SandboxShape {
                vcpu: rec.vcpu,
                ram_mb: rec.ram_mb,
                disk_mb: rec.disk_mb,
            },
        );
        let path = format!("/v1/sandboxes/{}", rec.id);
        let _ = self.agent_client.call(&rec.machine, "DELETE", &path, AgentCall::default()).await;
        Ok(())
    }

    pub async fn set_timeout(
        &self,
        team: &str,
        id: &str,
        timeout_secs: i64,
    ) -> Result<(), SandboxApiError> {
        if !(1..=MAX_TIMEOUT_SECS).contains(&timeout_secs) {
            return Err(SandboxApiError::invalid("timeout must be between 1 and 86400 seconds"));
        }
        let rec = self.owned_sandbox(team, id)?;
        if !rec.state.is_alive() {
            return Err(SandboxApiError::not_found());
        }
        let new_end = self.clock.now_secs() + timeout_secs;
        let _ = self.sandboxes.set_end_at(&rec.id, new_end);
        Ok(())
    }

    pub async fn pause(&self, team: &str, id: &str) -> Result<(), SandboxApiError> {
        let rec = self.owned_sandbox(team, id)?;
        if !rec.state.is_alive() {
            return Err(SandboxApiError::not_found());
        }
        let _ = self.sandboxes.pause(&rec.id);
        let path = format!("/v1/sandboxes/{}/pause", rec.id);
        let _ = self.agent_client.call(&rec.machine, "POST", &path, AgentCall::default()).await;
        Ok(())
    }

    pub async fn metrics(
        &self,
        team: &str,
        id: &str,
        start: Option<i64>,
        end: Option<i64>,
    ) -> Result<Value, SandboxApiError> {
        let rec = self.owned_sandbox(team, id)?;
        let mut path = format!("/v1/sandboxes/{}/metrics", rec.id);
        if let Some(s) = start {
            path.push_str(&format!("?start={s}"));
            if let Some(e) = end {
                path.push_str(&format!("&end={e}"));
            }
        }
        match self.agent_client.call(&rec.machine, "GET", &path, AgentCall::default()).await {
            Ok(reply) => Ok(reply.json.unwrap_or_else(|| json!([]))),
            Err(_) => Ok(json!([])),
        }
    }

    pub async fn connect(
        &self,
        team: &str,
        id: &str,
        timeout_secs: Option<i64>,
    ) -> Result<(Value, bool), SandboxApiError> {
        let mut rec = self.owned_sandbox(team, id)?;
        if !rec.state.is_alive() {
            return Err(SandboxApiError::not_found());
        }
        let resumed = rec.state == SandboxState::Paused;
        if resumed {
            let _ = self.sandboxes.resume(&rec.id);
            rec.state = SandboxState::Running;
        }
        if let Some(t) = timeout_secs {
            if !(1..=MAX_TIMEOUT_SECS).contains(&t) {
                return Err(SandboxApiError::invalid("timeout must be between 1 and 86400 seconds"));
            }
            let new_end = self.clock.now_secs() + t;
            let _ = self.sandboxes.set_end_at(&rec.id, new_end);
            rec.end_at = new_end;
        }
        Ok((self.sandbox_view(&rec, true), resumed))
    }

    pub fn expose_port(
        &self,
        team: &str,
        id: &str,
        port: i64,
    ) -> Result<(Value, bool), SandboxApiError> {
        if !(MIN_PORT..=MAX_PORT).contains(&port) {
            return Err(SandboxApiError::invalid("port must be between 1 and 65535"));
        }
        let rec = self.owned_sandbox(team, id)?;
        if rec.state != SandboxState::Running {
            return Err(SandboxApiError::new(
                StatusCode::CONFLICT,
                "sandbox_not_running",
                "Sandbox is not running.",
            ));
        }
        let now = self.clock.now_secs();
        let label = port_label(&self.secret_box, &rec.id, port);
        let (stored, created) = self
            .ports
            .expose(&rec.id, port, &label, now)
            .map_err(|_| internal_err())?;
        let (token, expires_at) =
            issue_port_token(&self.secret_box, &stored.label, &rec.id, port, now);
        let host = format!("{}.{}", stored.label, self.sandbox_domain.to_ascii_lowercase());
        let payload = json!({
            "host": host,
            "token": token,
            "expiresAt": iso_utc(expires_at),
        });
        Ok((payload, created))
    }

    // --- Panel operations ---

    pub fn list_keys_panel(&self) -> Result<Value, String> {
        let keys = self.api_keys.list_all(500).map_err(|e| e.to_string())?;
        let items: Vec<Value> = keys
            .into_iter()
            .map(|k| {
                json!({
                    "id": k.id,
                    "team": k.team,
                    "prefix": k.prefix,
                    "created_at": iso_utc(k.created_at),
                    "last_used_at": k.last_used_at.map(iso_utc),
                    "revoked_at": k.revoked_at.map(iso_utc),
                })
            })
            .collect();
        Ok(json!({ "keys": items }))
    }

    pub fn make_key_panel(&self, team_name: Option<&str>, actor: &str) -> Result<Value, String> {
        let now = self.clock.now_secs();
        let team = match team_name.map(str::trim).filter(|s| !s.is_empty()) {
            None | Some(DEFAULT_TEAM_NAME) => self.teams.ensure_default_team(now).map_err(|e| e.to_string())?,
            Some(name) => self.find_or_create_team(name, now)?,
        };
        let issued = ApiKeyRules::issue();
        let id = Self::new_id("sbk-");
        self.api_keys
            .create(&id, &team.id, &issued.prefix, &issued.secret_hash, now)
            .map_err(|e| e.to_string())?;
        let mut detail = HashMap::new();
        detail.insert("prefix".to_string(), issued.prefix.clone());
        let _ = self.audit.record(actor, "sandbox.key_create", Some(&team.id), &detail, now);
        Ok(json!({
            "id": id,
            "team": team.id,
            "team_name": team.name,
            "prefix": issued.prefix,
            "key": issued.key,
            "created_at": iso_utc(now),
        }))
    }

    pub fn revoke_key_panel(&self, id: &str, actor: &str) -> Result<bool, String> {
        let Some(existing) = self.api_keys.get(id).map_err(|e| e.to_string())? else {
            return Ok(false);
        };
        let now = self.clock.now_secs();
        let changed = self
            .api_keys
            .revoke(id, &existing.team, now)
            .map_err(|e| e.to_string())?;
        if changed {
            let mut detail = HashMap::new();
            detail.insert("prefix".to_string(), existing.prefix);
            let _ = self.audit.record(actor, "sandbox.key_revoke", Some(id), &detail, now);
        }
        Ok(true)
    }

    pub fn list_sandboxes_panel(&self) -> Result<Value, String> {
        let rows = self.sandboxes.list_alive(500).map_err(|e| e.to_string())?;
        let items: Vec<Value> = rows.iter().map(|r| self.sandbox_view(r, false)).collect();
        Ok(json!({ "sandboxes": items }))
    }

    pub async fn kill_sandbox_panel(&self, id: &str, actor: &str) -> Result<bool, String> {
        let Some(rec) = self.sandboxes.get(id).map_err(|e| e.to_string())? else {
            return Ok(false);
        };
        let now = self.clock.now_secs();
        let _ = self.sandboxes.end(&rec.id, now, SandboxEndReason::Deleted);
        let _ = self.usage.record(
            &rec.team,
            &rec.id,
            rec.created_at,
            now,
            SandboxShape { vcpu: rec.vcpu, ram_mb: rec.ram_mb, disk_mb: rec.disk_mb },
        );
        let _ = self.audit.record(actor, "sandbox.kill", Some(id), &HashMap::new(), now);
        let path = format!("/v1/sandboxes/{}", rec.id);
        let _ = self.agent_client.call(&rec.machine, "DELETE", &path, AgentCall::default()).await;
        Ok(true)
    }

    pub async fn pause_sandbox_panel(&self, id: &str, actor: &str) -> Result<bool, String> {
        let Some(rec) = self.sandboxes.get(id).map_err(|e| e.to_string())? else {
            return Ok(false);
        };
        let _ = self.sandboxes.pause(&rec.id);
        let _ = self.audit.record(actor, "sandbox.pause", Some(id), &HashMap::new(), self.clock.now_secs());
        let path = format!("/v1/sandboxes/{}/pause", rec.id);
        let _ = self.agent_client.call(&rec.machine, "POST", &path, AgentCall::default()).await;
        Ok(true)
    }

    pub fn usage_panel(&self, days: Option<i64>) -> Result<Value, String> {
        let window_days = days.filter(|d| (1..=MAX_USAGE_DAYS).contains(d)).unwrap_or(DEFAULT_USAGE_DAYS);
        let now = self.clock.now_secs();
        let from = now - window_days * 86_400;
        let teams = self.usage.totals_by_team(from, now, 500).map_err(|e| e.to_string())?;
        Ok(json!({
            "days": window_days,
            "from": iso_utc(from),
            "to": iso_utc(now),
            "teams": teams,
        }))
    }

    fn owned_sandbox(&self, team: &str, id: &str) -> Result<SandboxRecord, SandboxApiError> {
        let rec = self
            .sandboxes
            .get(id)
            .map_err(|_| internal_err())?
            .ok_or_else(SandboxApiError::not_found)?;
        if rec.team != team {
            return Err(SandboxApiError::not_found());
        }
        Ok(rec)
    }

    fn pick_machine(&self) -> String {
        self.machines
            .list(self.clock.now_secs())
            .ok()
            .and_then(|list| list.into_iter().next().map(|m| m.id))
            .unwrap_or_else(|| "local".to_string())
    }

    fn find_or_create_team(&self, name: &str, now: i64) -> Result<root_store::sandboxes_store::TeamRecord, String> {
        if let Some(existing) = self.teams.find_by_name(name).map_err(|e| e.to_string())? {
            return Ok(existing);
        }
        let id = Self::new_id("team-");
        self.teams
            .create(&id, name, TeamLimits::standard(), now)
            .map_err(|e| e.to_string())
    }

    fn sandbox_view(&self, rec: &SandboxRecord, include_access_token: bool) -> Value {
        let mut obj = json!({
            "sandboxID": rec.id,
            "templateID": rec.template,
            "state": rec.state.as_str(),
            "cpuCount": rec.vcpu,
            "memoryMB": rec.ram_mb,
            "diskSizeMB": rec.disk_mb,
            "startedAt": iso_utc(rec.created_at),
            "endAt": iso_utc(rec.end_at),
            "domain": self.sandbox_domain,
        });
        if include_access_token {
            if let Some(map) = obj.as_object_mut() {
                map.insert(
                    "envdAccessToken".to_string(),
                    Value::String(envd_access_token(&self.secret_box, &rec.id)),
                );
            }
        }
        obj
    }
}

fn internal_err() -> SandboxApiError {
    SandboxApiError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "internal",
        "Something went wrong on our side.",
    )
}

fn iso_utc(secs: i64) -> String {
    let chrono::LocalResult::Single(dt) = Utc.timestamp_opt(secs, 0) else {
        return "1970-01-01T00:00:00Z".to_string();
    };
    dt.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}
