//! Live discovery and lifecycle for unowned Docker, Incus, and Apple services (`ExternalServicesService.swift`).

use crate::agent_client::{AgentCall, AgentClient, AgentReply};
use crate::http::ApiFailure;
use axum::http::StatusCode;
use ms_core::{Clock, Tokens};
use root_core::{HelperFailureText, OrderFollowing};
use root_store::{AuditStore, CommandRow, CommandStore, MachineError, MachineStore};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

pub const HELPER_TIMEOUT_SECONDS: u64 = 10;
const LIST_PATH: &str = "/v1/external-services";
const OFFLINE_STATE: &str = "offline";
const MAX_SERVICES: usize = 256;
const MAX_WARNINGS: usize = 12;
const MAX_NAME_CHARS: usize = 128;
const MAX_IMAGE_CHARS: usize = 256;
const MAX_WARNING_CHARS: usize = 300;
const MAX_NATIVE_BYTES: usize = 128;
const RUNTIMES: &[&str] = &["docker", "incus", "apple"];
const KINDS: &[&str] = &["vm", "container"];
const STATES: &[&str] = &["running", "stopped", "unknown"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExternalAction {
    Start,
    Stop,
    Restart,
}

impl ExternalAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Restart => "restart",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalServiceRecord {
    pub id: String,
    pub name: String,
    pub runtime: String,
    pub kind: String,
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalServiceWarning {
    pub runtime: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalServiceList {
    pub services: Vec<ExternalServiceRecord>,
    pub warnings: Vec<ExternalServiceWarning>,
}

/// Validates `<runtime>:<native_id>` where runtime is `docker|incus|apple`.
pub fn is_valid_external_id(id: &str, expected_runtime: Option<&str>) -> bool {
    let Some((runtime, native)) = id.split_once(':') else {
        return false;
    };
    if !RUNTIMES.contains(&runtime) {
        return false;
    }
    if expected_runtime.is_some_and(|exp| exp != runtime) {
        return false;
    }
    if native.is_empty() || native.len() > MAX_NATIVE_BYTES {
        return false;
    }
    let Some(first) = native.chars().next() else {
        return false;
    };
    if !first.is_ascii_alphanumeric() {
        return false;
    }
    native.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '-'))
}

fn validate_list(list: &ExternalServiceList) -> bool {
    if list.services.len() > MAX_SERVICES || list.warnings.len() > MAX_WARNINGS {
        return false;
    }
    let services_ok = list.services.iter().all(|s| {
        !s.name.is_empty()
            && s.name.chars().count() <= MAX_NAME_CHARS
            && KINDS.contains(&s.kind.as_str())
            && STATES.contains(&s.state.as_str())
            && is_valid_external_id(&s.id, Some(&s.runtime))
            && s.image.as_ref().is_none_or(|i| !i.is_empty() && i.chars().count() <= MAX_IMAGE_CHARS)
    });
    let warnings_ok = list.warnings.iter().all(|w| {
        RUNTIMES.contains(&w.runtime.as_str())
            && !w.message.is_empty()
            && w.message.chars().count() <= MAX_WARNING_CHARS
    });
    services_ok && warnings_ok
}

fn unreachable() -> ApiFailure {
    ApiFailure::new(StatusCode::BAD_GATEWAY, "machine_unreachable", "the machine could not be reached")
}

fn new_command_id() -> String {
    let suffix: String = Tokens::random_with_bytes(9)
        .to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(12)
        .collect();
    format!("rc-{suffix}")
}

#[derive(Clone)]
pub struct ExternalServicesService {
    machines: MachineStore,
    commands: CommandStore,
    audit: AuditStore,
    client: AgentClient,
    clock: Arc<dyn Clock>,
}

impl ExternalServicesService {
    pub fn new(
        machines: MachineStore,
        commands: CommandStore,
        audit: AuditStore,
        client: AgentClient,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self { machines, commands, audit, client, clock }
    }

    pub fn owns(command: &CommandRow) -> bool {
        command.workload_id.is_none()
            && command.params.contains_key("external_id")
            && matches!(command.r#type.as_str(), "start" | "stop" | "restart")
    }

    pub fn resume(&self) {
        let Ok(unfinished) = self.commands.unfinished() else {
            return;
        };
        for command in unfinished {
            if Self::owns(&command) {
                self.follow(command.id, command.machine);
            }
        }
    }

    pub async fn list(&self, machine: &str) -> Result<ExternalServiceList, ApiFailure> {
        self.require_machine(machine)?;
        self.discover(machine).await
    }

    pub async fn act(
        &self,
        actor: &str,
        machine: &str,
        external_id: &str,
        action: ExternalAction,
    ) -> Result<CommandRow, ApiFailure> {
        self.require_machine(machine)?;
        if !is_valid_external_id(external_id, None) {
            return Err(ApiFailure::not_found());
        }
        let found = self.discover(machine).await?;
        if !found.services.iter().any(|s| s.id == external_id) {
            return Err(ApiFailure::not_found());
        }
        let id = new_command_id();
        let mut params = HashMap::new();
        params.insert("external_id".to_owned(), external_id.to_owned());
        let now = self.clock.now_secs();
        self.commands.create(&id, machine, None, action.as_str(), &params, actor, now)?;
        let mut detail = HashMap::new();
        detail.insert("external_id".to_owned(), external_id.to_owned());
        detail.insert("command".to_owned(), id.clone());
        self.audit.record(actor, &format!("external_service.{}", action.as_str()), Some(machine), &detail, now)?;
        self.send(&id, machine, external_id, action).await
    }

    fn require_machine(&self, id: &str) -> Result<(), ApiFailure> {
        let machine = match self.machines.get(id, self.clock.now_secs()) {
            Ok(m) => m,
            Err(MachineError::NotFound) => return Err(ApiFailure::not_found()),
            Err(MachineError::Database(e)) => return Err(ApiFailure::from(e)),
            Err(_) => return Err(ApiFailure::internal()),
        };
        if machine.state == OFFLINE_STATE {
            return Err(unreachable());
        }
        Ok(())
    }

    async fn discover(&self, machine: &str) -> Result<ExternalServiceList, ApiFailure> {
        let call = AgentCall {
            timeout: Some(Duration::from_secs(HELPER_TIMEOUT_SECONDS)),
            ..Default::default()
        };
        let reply = self.client.call(machine, "GET", LIST_PATH, call).await.map_err(|_| unreachable())?;
        if reply.status == 404 {
            return Err(ApiFailure::not_found());
        }
        if reply.status != 200 {
            return Err(unreachable());
        }
        let list: ExternalServiceList = serde_json::from_slice(&reply.data).map_err(|_| unreachable())?;
        if !validate_list(&list) {
            return Err(unreachable());
        }
        Ok(list)
    }

    async fn send(
        &self,
        id: &str,
        machine: &str,
        external_id: &str,
        action: ExternalAction,
    ) -> Result<CommandRow, ApiFailure> {
        let path = format!("{LIST_PATH}/{external_id}/{}", action.as_str());
        let call = AgentCall { command_id: Some(id.to_owned()), ..Default::default() };
        let reply = match self.client.call(machine, "POST", &path, call).await {
            Ok(r) => r,
            Err(_) => {
                let mut res = HashMap::new();
                res.insert("error".to_owned(), "the machine could not be reached".to_owned());
                let _ = self.finish(id, "failed", &res);
                return Err(unreachable());
            }
        };
        if reply.status != 202 {
            return Err(self.refused(id, &reply)?);
        }
        self.commands.update(id, "running", None, self.clock.now_secs())?;
        self.follow(id.to_owned(), machine.to_owned());
        self.commands.get(id)?.ok_or_else(ApiFailure::internal)
    }

    fn refused(&self, id: &str, reply: &AgentReply) -> Result<ApiFailure, ApiFailure> {
        let message = reply
            .json
            .as_ref()
            .and_then(|v| v.get("error"))
            .and_then(|e| e.get("message"))
            .and_then(|m| m.as_str())
            .unwrap_or("the machine refused");
        let mut raw = HashMap::new();
        raw.insert("error".to_owned(), message.to_owned());
        let cleaned = HelperFailureText::clean_result(&raw);
        let _ = self.finish(id, "failed", &cleaned);
        if reply.status == 404 {
            return Ok(ApiFailure::not_found());
        }
        Ok(ApiFailure::new(StatusCode::BAD_GATEWAY, "machine_refused", "the machine refused the request"))
    }

    fn follow(&self, id: String, machine: String) {
        let svc = self.clone();
        tokio::spawn(async move {
            let mut silent = 0usize;
            for _ in 0..OrderFollowing::GIVE_UP_AFTER_SECONDS {
                tokio::time::sleep(Duration::from_secs(OrderFollowing::POLL_SECONDS as u64)).await;
                let path = format!("/v1/commands/{id}");
                let Ok(reply) = svc.client.call(&machine, "GET", &path, AgentCall::default()).await else {
                    silent += 1;
                    if silent >= OrderFollowing::LOST_CONTACT_AFTER_POLLS as usize {
                        svc.lost(&id, "lost contact with the machine");
                        return;
                    }
                    continue;
                };
                silent = 0;
                let state = reply.json.as_ref().and_then(|v| v.get("state")).and_then(|s| s.as_str());
                if let Some(st @ ("succeeded" | "failed")) = state {
                    let result = extract_string_map(reply.json.as_ref().and_then(|v| v.get("result")));
                    let _ = svc.finish(&id, st, &HelperFailureText::clean_result(&result));
                    return;
                }
            }
            svc.lost(&id, "gave up waiting");
        });
    }

    fn lost(&self, id: &str, why: &str) {
        let mut res = HashMap::new();
        res.insert("error".to_owned(), why.to_owned());
        let _ = self.finish(id, "failed", &res);
    }

    fn finish(&self, id: &str, state: &str, result: &HashMap<String, String>) -> Result<(), ApiFailure> {
        let now = self.clock.now_secs();
        self.commands.update(id, state, Some(result), now)?;
        let Some(row) = self.commands.get(id)? else {
            return Ok(());
        };
        let mut detail = result.clone();
        detail.insert("command".to_owned(), id.to_owned());
        let _ = self.audit.record("root", &format!("external_service.{}_{state}", row.r#type), Some(&row.machine), &detail, now);
        Ok(())
    }
}

fn extract_string_map(value: Option<&Value>) -> HashMap<String, String> {
    let Some(Value::Object(map)) = value else {
        return HashMap::new();
    };
    map.iter()
        .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_owned())))
        .collect()
}
