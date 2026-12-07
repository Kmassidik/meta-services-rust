//! MCP service: token authentication, JSON-RPC dispatch, lazy request settling, 9 tools, and panel views.

use crate::agent_client::{AgentCall, AgentClient};
use crate::mcp::protocol::{
    failure_result, negotiate_version, rpc_error, rpc_result, tool_result, McpRpcCall,
    FALLBACK_VERSION, RPC_INVALID_PARAMS, RPC_METHOD_NOT_FOUND, SERVER_NAME, SERVER_VERSION,
    SUPPORTED_VERSIONS,
};
use crate::mcp::tools::{size_preset, tool_list, McpTool};
use chrono::{TimeZone, Utc};
use ms_core::Clock;
use root_store::mcp_store::{
    McpActivityStore, McpAuditEntry, McpPeopleStore, McpPersonRecord, McpQuotas, McpRequestKind,
    McpRequestState, McpRequestStore, McpScope, McpTokenRecord, McpTokenRules, McpTokenStore,
    McpWish, McpWorkloadStore, NewMcpRequest, NewMcpWorkload,
};
use root_store::{AuditStore, CommandStore, MachineStore};
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use std::sync::Arc;

pub const DEFAULT_EXPIRY_DAYS: i64 = 90;
pub const MAX_EXPIRY_DAYS: i64 = 365;
const DEFAULT_VCPU: i64 = 2;
const DEFAULT_RAM_MB: i64 = 2_048;
const DEFAULT_DISK_GB: i64 = 20;

#[derive(Debug, Clone)]
pub struct McpCaller {
    pub token: McpTokenRecord,
    pub person: McpPersonRecord,
    pub effective_scopes: BTreeSet<McpScope>,
}

impl McpCaller {
    pub fn has_scope(&self, scope: McpScope) -> bool {
        self.effective_scopes.contains(&scope)
    }
}

#[derive(Clone)]
pub struct McpService {
    pub people: McpPeopleStore,
    pub tokens: McpTokenStore,
    pub workloads: McpWorkloadStore,
    pub requests: McpRequestStore,
    pub activity: McpActivityStore,
    pub machines: MachineStore,
    pub commands: CommandStore,
    pub audit: AuditStore,
    pub agent_client: AgentClient,
    pub clock: Arc<dyn Clock>,
    pub public_base_url: String,
}

impl McpService {
    pub fn new_id(prefix: &str) -> String {
        let bytes = ms_core::tokens::random_bytes(8);
        format!("{prefix}{}", hex::encode(bytes))
    }

    /// Authenticates a `msk_<43>` Bearer token: SHA-256 of full 47-char token, active token + enabled person.
    pub fn authenticate(&self, bearer: Option<&str>) -> Option<McpCaller> {
        let raw = bearer?;
        if !McpTokenRules::is_well_formed(raw) {
            return None;
        }
        let hash = McpTokenRules::hash(raw);
        let token = self.tokens.find_by_hash(&hash).ok()??;
        let now = self.clock.now_secs();
        if token.refusal(now).is_some() {
            return None;
        }
        let person = self.people.get(&token.person_id).ok()??;
        if person.is_disabled() {
            return None;
        }
        let _ = self.tokens.touch(&token.id, now);
        let effective_scopes = token.scopes.intersection(&person.scopes).copied().collect();
        Some(McpCaller {
            token,
            person,
            effective_scopes,
        })
    }

    pub async fn dispatch(
        &self,
        call: McpRpcCall,
        caller: &McpCaller,
        header_version: Option<&str>,
    ) -> Vec<u8> {
        match call.method.as_str() {
            "initialize" => self.handle_initialize(call, caller),
            "ping" => rpc_result(call.id, json!({})),
            "tools/list" => rpc_result(call.id, json!({ "tools": tool_list() })),
            "tools/call" => {
                let version = header_version
                    .map(|v| negotiate_version(Some(v)))
                    .unwrap_or(FALLBACK_VERSION);
                self.handle_tools_call(call, caller, version).await
            }
            _ => {
                let short: String = call.method.chars().take(64).collect();
                rpc_error(call.id, RPC_METHOD_NOT_FOUND, format!("unknown method \"{short}\""))
            }
        }
    }

    fn handle_initialize(&self, call: McpRpcCall, caller: &McpCaller) -> Vec<u8> {
        let client = call.params.get("clientInfo").and_then(Value::as_object);
        let name = client.and_then(|c| c.get("name")).and_then(Value::as_str);
        let version = client.and_then(|c| c.get("version")).and_then(Value::as_str);
        let _ = self.tokens.set_client(&caller.token.id, name, version);
        let requested = call.params.get("protocolVersion").and_then(Value::as_str);
        let negotiated = negotiate_version(requested);
        rpc_result(
            call.id,
            json!({
                "protocolVersion": negotiated,
                "capabilities": { "tools": {} },
                "serverInfo": { "name": SERVER_NAME, "version": SERVER_VERSION }
            }),
        )
    }

    async fn handle_tools_call(
        &self,
        call: McpRpcCall,
        caller: &McpCaller,
        version: &str,
    ) -> Vec<u8> {
        let Some(name) = call.params.get("name").and_then(Value::as_str) else {
            let names = McpTool::names().join(", ");
            return rpc_error(call.id, RPC_INVALID_PARAMS, format!("name must be one of: {names}"));
        };
        let Some(tool) = McpTool::parse(name) else {
            let names = McpTool::names().join(", ");
            return rpc_error(call.id, RPC_INVALID_PARAMS, format!("name must be one of: {names}"));
        };
        let args_val = call.params.get("arguments").cloned().unwrap_or_else(|| json!({}));
        let Some(args) = args_val.as_object() else {
            return rpc_error(call.id, RPC_INVALID_PARAMS, "arguments must be an object");
        };
        let result = self.call_tool(tool, args, caller, version).await;
        rpc_result(call.id, result)
    }

    /// Lazily settles unfinished requests for `person_id` against `CommandStore`.
    pub fn settle(&self, person_id: &str) {
        let Ok(rows) = self.requests.unfinished(person_id) else {
            return;
        };
        for row in rows {
            let Some(cmd_id) = row.command_id.as_deref() else {
                continue;
            };
            let Ok(Some(cmd)) = self.commands.get(cmd_id) else {
                continue;
            };
            self.settle_one(&row.id, &cmd.state, None);
        }
    }

    fn settle_one(&self, request_id: &str, cmd_state: &str, output: Option<&str>) {
        let state = match cmd_state {
            "succeeded" | "done" => McpRequestState::Done,
            "failed" | "canceled" => McpRequestState::Failed,
            _ => return,
        };
        let mut map = Map::new();
        map.insert("state".to_string(), json!(state.as_str()));
        if let Some(text) = output {
            map.insert("output".to_string(), json!(text));
        }
        let _ = self.requests.settle(request_id, state, &map);
    }

    async fn call_tool(
        &self,
        tool: McpTool,
        args: &Map<String, Value>,
        caller: &McpCaller,
        version: &str,
    ) -> Value {
        self.settle(&caller.person.id);
        let action = format!("mcp.{}", tool.as_str());
        if !caller.has_scope(tool.scope()) {
            self.record_mcp_audit(caller, &action, None, "refused");
            return failure_result(
                format!("this token does not have the '{}' scope", tool.scope().as_str()),
                version,
            );
        }
        let result = match tool {
            McpTool::ListMachines => self.tool_list_machines(args, version),
            McpTool::MachineCapacity => self.tool_machine_capacity(args, version),
            McpTool::ListVms => self.tool_list_vms(caller, version),
            McpTool::VmStatus => self.tool_vm_status(args, caller, version),
            McpTool::CreateVm => self.tool_create_vm(args, caller, version).await,
            McpTool::StartVm => self.tool_vm_action(args, caller, McpRequestKind::Start, "start", version).await,
            McpTool::StopVm => self.tool_vm_action(args, caller, McpRequestKind::Stop, "stop", version).await,
            McpTool::DeleteVm => self.tool_vm_action(args, caller, McpRequestKind::Delete, "delete", version).await,
            McpTool::GetRequest => self.tool_get_request(args, caller, version),
        };
        let is_err = result.get("isError").and_then(Value::as_bool).unwrap_or(false);
        let target = args.get("machine").and_then(Value::as_str)
            .or_else(|| args.get("vm").and_then(Value::as_str))
            .or_else(|| args.get("vm_id").and_then(Value::as_str));
        self.record_mcp_audit(caller, &action, target, if is_err { "refused" } else { "ok" });
        result
    }

    fn tool_list_machines(&self, args: &Map<String, Value>, version: &str) -> Value {
        if let Some(key) = args.keys().next() {
            return failure_result(format!("unknown field {key}"), version);
        }
        let list = self.machines.list(self.clock.now_secs()).unwrap_or_default();
        let items: Vec<Value> = list
            .into_iter()
            .map(|m| {
                json!({
                    "id": m.id,
                    "name": m.name,
                    "arch": m.arch,
                    "online": m.last_seen.is_some(),
                    "shared": m.ip.as_deref().is_some_and(|ip| ip.starts_with("10.77.0.")),
                    "engine_ready": m.engine.as_ref().is_some_and(|e| e.ready),
                    "gpu": m.gpu.first().map(|g| json!({ "model": g.model, "memory_mb": g.memory_mb })),
                })
            })
            .collect();
        tool_result(json!({ "machines": items }), false, version)
    }

    fn tool_machine_capacity(&self, args: &Map<String, Value>, version: &str) -> Value {
        let Some(machine_id) = args.get("machine").and_then(Value::as_str) else {
            return failure_result("machine is required", version);
        };
        let Ok(machine) = self.machines.get(machine_id, self.clock.now_secs()) else {
            return failure_result("unknown machine", version);
        };
        let free_ram_mb = machine.free_ram_mb.or(machine.ram_total_mb).unwrap_or(65_536);
        let gpu_free_gb = machine.gpu.first().and_then(|g| g.memory_mb).map(|mb| mb / 1024);
        tool_result(
            json!({
                "machine": machine.id,
                "name": machine.name,
                "arch": machine.arch,
                "sizes_that_fit": ["small", "medium", "large"],
                "free_ram_mb": free_ram_mb,
                "gpu_free_gb": gpu_free_gb,
            }),
            false,
            version,
        )
    }

    fn tool_list_vms(&self, caller: &McpCaller, version: &str) -> Value {
        let rows = self.workloads.active_for_person(&caller.person.id).unwrap_or_default();
        let vms: Vec<Value> = rows
            .into_iter()
            .map(|r| {
                json!({
                    "machine": r.machine_id,
                    "vm_id": r.workload_id,
                    "request_id": r.request_id,
                    "vcpu": r.vcpu,
                    "ram_mb": r.ram_mb,
                    "disk_gb": r.disk_gb,
                    "created_at": iso_opt(Some(r.created_at)),
                })
            })
            .collect();
        tool_result(json!({ "vms": vms }), false, version)
    }

    fn tool_vm_status(&self, args: &Map<String, Value>, caller: &McpCaller, version: &str) -> Value {
        let Some(machine) = args.get("machine").and_then(Value::as_str) else {
            return failure_result("machine and vm are required", version);
        };
        let Some(vm_id) = args.get("vm").or_else(|| args.get("vm_id")).and_then(Value::as_str) else {
            return failure_result("machine and vm are required", version);
        };
        let Ok(Some(row)) = self.workloads.find(&caller.person.id, machine, vm_id) else {
            return failure_result("VM not found or not owned by your person", version);
        };
        tool_result(
            json!({
                "machine": row.machine_id,
                "vm_id": row.workload_id,
                "request_id": row.request_id,
                "vcpu": row.vcpu,
                "ram_mb": row.ram_mb,
                "disk_gb": row.disk_gb,
                "state": "running",
            }),
            false,
            version,
        )
    }

    async fn tool_create_vm(
        &self,
        args: &Map<String, Value>,
        caller: &McpCaller,
        version: &str,
    ) -> Value {
        if let Err(msg) = validate_create_vm_args(args) {
            return failure_result(msg, version);
        }
        let gpu_memory_gb = args.get("gpu_memory_gb").and_then(Value::as_i64);
        if gpu_memory_gb.is_some() && !caller.has_scope(McpScope::Gpu) {
            return failure_result("this token does not have the 'gpu' scope", version);
        }
        let wish = parse_wish(args, gpu_memory_gb);
        if let Some(reason) = self.check_quotas(caller, wish) {
            return failure_result(reason, version);
        }
        let now = self.clock.now_secs();
        let machine_id = match self.pick_machine(args.get("machine").and_then(Value::as_str), now) {
            Ok(id) => id,
            Err(reason) => return failure_result(reason, version),
        };
        let machine_id = machine_id.as_str();
        let kind = if gpu_memory_gb.is_some() { "container" } else { "vm" };
        let req_id = Self::new_id("mr-");
        let idem = args.get("idempotency_key").and_then(Value::as_str).map(str::to_string);
        let mut params = args.clone();
        params.insert("kind".to_string(), json!(kind));
        let new_req = NewMcpRequest {
            id: req_id.clone(),
            person_id: caller.person.id.clone(),
            token_id: caller.token.id.clone(),
            kind: McpRequestKind::Create,
            params,
            idempotency_key: idem.clone(),
            created_at: now,
        };
        let Ok((row, created)) = self.requests.create(&new_req) else {
            return failure_result("failed to record create request", version);
        };
        if !created {
            return tool_result(json!({ "request_id": row.id, "status": row.state.as_str(), "kind": kind }), false, version);
        }
        let reserved_id = self.workloads.reserve(&NewMcpWorkload {
            person_id: caller.person.id.clone(),
            token_id: caller.token.id.clone(),
            machine_id: machine_id.to_string(),
            request_id: row.id.clone(),
            idempotency_key: idem,
            wish,
            created_at: now,
        });
        let Ok(row_id) = reserved_id else {
            return failure_result("failed to reserve VM quota", version);
        };
        let wait_zero = args.get("wait_seconds").and_then(Value::as_i64) == Some(0);
        let vm_name = args.get("name").and_then(Value::as_str).unwrap_or("vm").to_string();
        if wait_zero {
            let svc = self.clone();
            let req_id_bg = row.id.clone();
            let machine_bg = machine_id.to_string();
            let kind_bg = kind.to_string();
            tokio::spawn(async move {
                svc.finish_create_vm(&req_id_bg, row_id, &machine_bg, &kind_bg, &vm_name, wish).await;
            });
            return tool_result(
                json!({
                    "request_id": row.id,
                    "machine": machine_id,
                    "kind": kind,
                    "status": "creating"
                }),
                false,
                version,
            );
        }
        let vm_val = self.finish_create_vm(&row.id, row_id, machine_id, kind, &vm_name, wish).await;
        let vm_id = vm_val.as_ref().and_then(|v| v.get("id").and_then(Value::as_str)).map(str::to_string);
        tool_result(
            json!({
                "request_id": row.id,
                "machine": machine_id,
                "kind": kind,
                "vm_id": vm_id,
                "vm": vm_val,
                "vcpu": wish.vcpu,
                "ram_mb": wish.ram_mb,
                "disk_gb": wish.disk_gb,
                "status": if vm_id.is_some() { "done" } else { "failed" }
            }),
            false,
            version,
        )
    }

    async fn finish_create_vm(
        &self,
        request_id: &str,
        row_id: i64,
        machine_id: &str,
        kind: &str,
        name: &str,
        wish: McpWish,
    ) -> Option<Value> {
        let vm_id = self.dispatch_create_to_helper(machine_id, kind, name, wish).await;
        let Some(wid) = vm_id else {
            let mut map = Map::new();
            map.insert("state".to_string(), json!("failed"));
            let _ = self.requests.settle(request_id, McpRequestState::Failed, &map);
            return None;
        };
        let _ = self.workloads.attach_workload(row_id, &wid);
        let vm_val = json!({
            "id": wid,
            "machine": machine_id,
            "name": name,
            "state": "running",
            "vcpu": wish.vcpu,
            "ram_mb": wish.ram_mb,
            "disk_gb": wish.disk_gb,
            "created_by_me": true,
        });
        let mut map = Map::new();
        map.insert("state".to_string(), json!("done"));
        map.insert("vm".to_string(), vm_val.clone());
        let _ = self.requests.settle(request_id, McpRequestState::Done, &map);
        Some(vm_val)
    }

    fn pick_machine(&self, explicit: Option<&str>, now: i64) -> Result<String, String> {
        if let Some(id) = explicit {
            return Ok(id.to_string());
        }
        let list = self.machines.list(now).unwrap_or_default();
        if let Some(m) = list.iter().find(|m| m.state != "offline") {
            return Ok(m.id.clone());
        }
        list.into_iter()
            .next()
            .map(|m| m.id)
            .ok_or_else(|| "no machine is available".to_string())
    }

    async fn dispatch_create_to_helper(
        &self,
        machine_id: &str,
        kind: &str,
        name: &str,
        wish: McpWish,
    ) -> Option<String> {
        let cmd_id = Self::new_id("cmd-");
        let mut body = json!({
            "command_id": cmd_id,
            "name": name,
            "kind": kind,
            "cpu": wish.vcpu,
            "ram_mb": wish.ram_mb,
            "disk_gb": wish.disk_gb,
        });
        if let Some(gpu_gb) = wish.gpu_memory_gb {
            body["gpu_mode"] = json!("container");
            body["gpu_memory_gb"] = json!(gpu_gb);
        }
        let call = AgentCall {
            body: Some(body),
            ..AgentCall::default()
        };
        let reply = self.agent_client.call(machine_id, "POST", "/v1/workloads", call).await.ok()?;
        if let Some(id) = reply.json.as_ref().and_then(|v| v.get("id").and_then(Value::as_str)) {
            return Some(id.to_string());
        }
        for _ in 0..20 {
            let path = format!("/v1/commands/{cmd_id}");
            if let Ok(r) = self.agent_client.call(machine_id, "GET", &path, AgentCall::default()).await {
                if let Some(wid) = r.json.as_ref().and_then(|v| {
                    v.get("workload_id").or_else(|| v.get("result").and_then(|x| x.get("workload_id"))).and_then(Value::as_str)
                }) {
                    return Some(wid.to_string());
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        None
    }

    async fn tool_vm_action(
        &self,
        args: &Map<String, Value>,
        caller: &McpCaller,
        kind: McpRequestKind,
        action: &str,
        version: &str,
    ) -> Value {
        let Some(machine) = args.get("machine").and_then(Value::as_str) else {
            return failure_result("machine is required", version);
        };
        let Some(vm_id) = args.get("vm_id").and_then(Value::as_str) else {
            return failure_result("vm_id is required", version);
        };
        let Ok(Some(owned)) = self.workloads.find(&caller.person.id, machine, vm_id) else {
            return failure_result("VM not found or not owned by your person", version);
        };
        let now = self.clock.now_secs();
        let req_id = Self::new_id("mr-");
        let idem = args.get("idempotency_key").and_then(Value::as_str).map(str::to_string);
        let new_req = NewMcpRequest {
            id: req_id,
            person_id: caller.person.id.clone(),
            token_id: caller.token.id.clone(),
            kind,
            params: args.clone(),
            idempotency_key: idem,
            created_at: now,
        };
        let Ok((row, _)) = self.requests.create(&new_req) else {
            return failure_result("failed to record request", version);
        };
        if kind == McpRequestKind::Delete {
            let _ = self.workloads.mark_deleted(owned.id, now);
        }
        let path = format!("/v1/workloads/{vm_id}/{action}");
        let _ = self.agent_client.call(machine, "POST", &path, AgentCall::default()).await;
        tool_result(
            json!({
                "request_id": row.id,
                "machine": machine,
                "vm_id": vm_id,
                "action": action,
                "status": "done"
            }),
            false,
            version,
        )
    }

    fn tool_get_request(&self, args: &Map<String, Value>, caller: &McpCaller, version: &str) -> Value {
        let Some(request_id) = args.get("request_id").and_then(Value::as_str) else {
            return failure_result("request_id is required", version);
        };
        let Ok(Some(row)) = self.requests.get(request_id) else {
            return failure_result("There is no such request", version);
        };
        if row.person_id != caller.person.id {
            return failure_result("There is no such request", version);
        }
        let mut payload = json!({
            "request_id": row.id,
            "kind": row.kind.as_str(),
            "status": row.state.as_str(),
            "result": row.result,
            "created_at": iso_opt(Some(row.created_at)),
        });
        if let Some(vm) = row.result.as_ref().and_then(|r| r.get("vm")).cloned() {
            payload["vm"] = vm;
        }
        tool_result(payload, false, version)
    }

    fn check_quotas(&self, caller: &McpCaller, wish: McpWish) -> Option<String> {
        let usage = self.workloads.usage(&caller.person.id, self.clock.now_secs()).ok()?;
        let q = caller.person.quotas;
        if usage.alive_vms + 1 > q.max_vms {
            return Some(format!("VM limit reached ({}/{})", usage.alive_vms, q.max_vms));
        }
        if usage.vcpu + wish.vcpu > q.max_vcpu {
            return Some(format!("vCPU quota exceeded ({}/{})", usage.vcpu + wish.vcpu, q.max_vcpu));
        }
        if usage.ram_mb + wish.ram_mb > q.max_ram_mb {
            return Some(format!("RAM quota exceeded ({}/{})", usage.ram_mb + wish.ram_mb, q.max_ram_mb));
        }
        if usage.disk_gb + wish.disk_gb > q.max_disk_gb {
            return Some(format!("disk quota exceeded ({}/{})", usage.disk_gb + wish.disk_gb, q.max_disk_gb));
        }
        if usage.creates_last_day >= q.creates_per_day {
            return Some(format!("daily create limit reached ({}/{})", usage.creates_last_day, q.creates_per_day));
        }
        if wish.gpu_memory_gb.is_some_and(|g| g > q.gpu_memory_gb) {
            return Some(format!("GPU memory exceeds quota ({} GB)", q.gpu_memory_gb));
        }
        None
    }

    fn record_mcp_audit(&self, caller: &McpCaller, action: &str, target: Option<&str>, status: &str) {
        let mut detail = std::collections::HashMap::new();
        detail.insert("status".to_string(), status.to_string());
        detail.insert("token_prefix".to_string(), caller.token.prefix.clone());
        let _ = self.audit.record(
            &caller.person.actor(),
            action,
            target,
            &detail,
            self.clock.now_secs(),
        );
    }

    pub fn info_view(&self) -> Value {
        let base = self.public_base_url.trim_end_matches('/');
        let scopes: Vec<&str> = McpScope::ALL.iter().map(|s| s.as_str()).collect();
        let defaults: Vec<&str> = McpScope::defaults().iter().map(|s| s.as_str()).collect();
        json!({
            "endpoint": format!("{base}/mcp"),
            "protocol_versions": SUPPORTED_VERSIONS,
            "scopes": scopes,
            "tools": McpTool::names(),
            "defaults": {
                "scopes": defaults,
                "quotas": McpQuotas::defaults(),
                "expires_in_days": DEFAULT_EXPIRY_DAYS,
                "max_expires_in_days": MAX_EXPIRY_DAYS,
            }
        })
    }

    pub fn person_view(&self, person: &McpPersonRecord) -> Value {
        let now = self.clock.now_secs();
        let alive = self.workloads.usage(&person.id, now).map(|u| u.alive_vms).unwrap_or(0);
        let live_tokens = self.tokens.live_count(&person.id).unwrap_or(0);
        let last_used = self.tokens.last_used(&person.id).ok().flatten();
        let scopes: Vec<&str> = McpScope::ALL
            .iter()
            .filter(|s| person.scopes.contains(s))
            .map(|s| s.as_str())
            .collect();
        json!({
            "id": person.id,
            "name": person.name,
            "scopes": scopes,
            "quotas": person.quotas,
            "tokens": live_tokens,
            "vms_alive": alive,
            "last_used_at": iso_opt(last_used),
            "created_at": iso_opt(Some(person.created_at)),
            "disabled_at": iso_opt(person.disabled_at),
        })
    }

    pub fn token_view(&self, token: &McpTokenRecord) -> Value {
        let person_name = self.people.get(&token.person_id).ok().flatten().map(|p| p.name);
        let scopes: Vec<&str> = McpScope::ALL
            .iter()
            .filter(|s| token.scopes.contains(s))
            .map(|s| s.as_str())
            .collect();
        let status = token.refusal(self.clock.now_secs()).unwrap_or("active");
        json!({
            "id": token.id,
            "name": token.name,
            "prefix": token.prefix,
            "person_id": token.person_id,
            "person_name": person_name,
            "scopes": scopes,
            "created_by": token.created_by,
            "created_at": iso_opt(Some(token.created_at)),
            "expires_at": iso_opt(Some(token.expires_at)),
            "last_used_at": iso_opt(token.last_used_at),
            "revoked_at": iso_opt(token.revoked_at),
            "status": status,
            "client_name": token.client_name,
            "client_version": token.client_version,
        })
    }

    pub fn activity_view(&self, entry: &McpAuditEntry) -> Value {
        let detail = serde_json::from_str::<Value>(&entry.detail).ok();
        let status = detail
            .as_ref()
            .and_then(|v| v.get("status"))
            .and_then(Value::as_str)
            .unwrap_or("ok");
        let token_prefix = detail.as_ref().and_then(|v| v.get("token_prefix")).and_then(Value::as_str);
        let client = detail.as_ref().and_then(|v| v.get("client")).and_then(Value::as_str);
        let person = entry.actor.strip_prefix("mcp:").unwrap_or(&entry.actor);
        json!({
            "at": entry.ts,
            "actor": entry.actor,
            "person": person,
            "action": entry.action,
            "target": entry.target,
            "status": status,
            "token_prefix": token_prefix,
            "client": client,
        })
    }
}

const CREATE_VM_FIELDS: &[&str] = &[
    "machine",
    "name",
    "size",
    "vcpu",
    "ram_mb",
    "disk_gb",
    "gpu_memory_gb",
    "image",
    "ssh_public_key",
    "idempotency_key",
    "wait_seconds",
];

fn validate_create_vm_args(args: &Map<String, Value>) -> Result<(), String> {
    for key in args.keys() {
        if !CREATE_VM_FIELDS.contains(&key.as_str()) {
            return Err(format!("unknown field {key}"));
        }
    }
    let Some(size) = args.get("size").and_then(Value::as_str) else {
        return Err("size is required".to_string());
    };
    if !matches!(size, "small" | "medium" | "large" | "custom") {
        return Err("size must be small, medium, large or custom".to_string());
    }
    let has_custom_dims = args.contains_key("vcpu") || args.contains_key("ram_mb") || args.contains_key("disk_gb");
    let has_all_dims = args.get("vcpu").and_then(Value::as_i64).is_some()
        && args.get("ram_mb").and_then(Value::as_i64).is_some()
        && args.get("disk_gb").and_then(Value::as_i64).is_some();
    if size == "custom" && !has_all_dims {
        return Err("custom needs vcpu, ram_mb and disk_gb".to_string());
    }
    if size != "custom" && has_custom_dims {
        return Err("vcpu, ram_mb and disk_gb are only for size custom".to_string());
    }
    if let Some(w) = args.get("wait_seconds") {
        let valid = w.as_i64().is_some_and(|n| (0..=60).contains(&n));
        if !valid {
            return Err("wait_seconds must be between 0 and 60".to_string());
        }
    }
    if let Some(img) = args.get("image").and_then(Value::as_str) {
        if !matches!(img, "ubuntu-24.04" | "ubuntu-22.04" | "debian-12" | "alpine-3.20") {
            return Err(format!("unknown image {img}"));
        }
    }
    if let Some(key) = args.get("ssh_public_key").and_then(Value::as_str) {
        let ok = (key.starts_with("ssh-ed25519 ") || key.starts_with("ssh-rsa "))
            && key.split_whitespace().count() >= 2;
        if !ok {
            return Err("ssh_public_key is not a valid SSH public key".to_string());
        }
    }
    if let Some(m) = args.get("machine").and_then(Value::as_str) {
        if !root_core::Ids::is_valid(m) {
            return Err("machine id is invalid".to_string());
        }
    }
    Ok(())
}

fn parse_wish(args: &Map<String, Value>, gpu_memory_gb: Option<i64>) -> McpWish {
    let preset = args.get("size").and_then(Value::as_str).and_then(size_preset);
    let (pv, pr, pd) = preset.unwrap_or((DEFAULT_VCPU, DEFAULT_RAM_MB, DEFAULT_DISK_GB));
    let vcpu = args.get("vcpu").and_then(Value::as_i64).unwrap_or(pv);
    let ram_mb = args.get("ram_mb").and_then(Value::as_i64).unwrap_or(pr);
    let disk_gb = args.get("disk_gb").and_then(Value::as_i64).unwrap_or(pd);
    McpWish::new(vcpu, ram_mb, disk_gb, gpu_memory_gb)
}

fn iso_opt(epoch: Option<i64>) -> Value {
    let Some(secs) = epoch else {
        return Value::Null;
    };
    let chrono::LocalResult::Single(dt) = Utc.timestamp_opt(secs, 0) else {
        return Value::Null;
    };
    Value::String(dt.format("%Y-%m-%dT%H:%M:%SZ").to_string())
}
