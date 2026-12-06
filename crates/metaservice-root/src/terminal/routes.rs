//! Terminal service and HTTP/WebSocket routes (`Terminal/TerminalService.swift` + `TerminalRoutes.swift`).

use super::bridge::{TerminalBridge, HOST_WORKLOAD_ID, SOCKET_FRAME_BYTES};
use super::frames::{CloseReason, TerminalSupport, NOT_SUPPORTED_MESSAGE};
use super::sessions::{ConsoleRefusal, TerminalSessions, MAX_TOTAL_CONSOLES};
use super::tickets::{ConsoleKey, TerminalTickets, TICKET_LIFETIME_SECONDS};
use crate::agent_client::{AgentClient, TunnelRoutes};
use crate::http::guards::require_origin;
use crate::http::{json_response, limit, operator_read, operator_write, remote_ip, ApiFailure};
use crate::state::AppState;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use axum::Router;
use ms_core::{Clock, Tokens};
use root_core::Ids;
use root_store::{AuditStore, MachineError, MachineStore};
use serde::Serialize;
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;

pub const TICKETS_PER_MINUTE: usize = 30;
const WINDOW_SECS: f64 = 60.0;
const OFFLINE_STATE: &str = "offline";
const RUNNING_STATE: &str = "running";

#[derive(Serialize)]
struct TicketReply {
    ticket: String,
    expires_in: i64,
}

pub struct TerminalService {
    machines: MachineStore,
    audit: AuditStore,
    clock: Arc<dyn Clock>,
    tickets: TerminalTickets,
    sessions: Arc<TerminalSessions>,
    bridge: TerminalBridge,
}

impl TerminalService {
    pub fn new(
        machines: MachineStore,
        audit: AuditStore,
        clock: Arc<dyn Clock>,
        client: AgentClient,
        tunnels: Arc<dyn TunnelRoutes>,
    ) -> Self {
        let sessions = Arc::new(TerminalSessions::new());
        let bridge = TerminalBridge::new(sessions.clone(), clock.clone(), client, tunnels);
        Self {
            machines,
            audit,
            clock,
            tickets: TerminalTickets::new(),
            sessions,
            bridge,
        }
    }

    pub fn issue_ticket(&self, operator_name: &str, key: ConsoleKey) -> Result<String, ApiFailure> {
        self.require_running(&key)?;
        let now = self.clock.now_secs();
        match self.sessions.reserve(key.clone(), now) {
            Ok(()) => {}
            Err(ConsoleRefusal::AlreadyOpen) => {
                return Err(ApiFailure::conflict("console_open", "this VM already has a console open"));
            }
            Err(ConsoleRefusal::TooMany) => {
                return Err(ApiFailure::new(
                    StatusCode::TOO_MANY_REQUESTS,
                    "too_many_consoles",
                    format!("{MAX_TOTAL_CONSOLES} consoles are open already: close one first"),
                ));
            }
        }
        let ticket = Tokens::random();
        self.tickets.issue(&ticket, operator_name, key, now);
        Ok(ticket)
    }

    pub fn redeem(&self, ticket: &str, operator_name: &str) -> Option<ConsoleKey> {
        self.tickets.redeem(ticket, operator_name, self.clock.now_secs())
    }

    fn require_running(&self, key: &ConsoleKey) -> Result<(), ApiFailure> {
        let now = self.clock.now_secs();
        let machine = match self.machines.get(&key.machine, now) {
            Ok(m) => m,
            Err(MachineError::NotFound) => return Err(ApiFailure::not_found()),
            Err(MachineError::Database(e)) => return Err(ApiFailure::from(e)),
            Err(_) => return Err(ApiFailure::internal()),
        };
        let os = machine.os.as_deref().unwrap_or("");
        if !TerminalSupport::is_supported(os, machine.capabilities.as_ref()) {
            return Err(ApiFailure::conflict("not_supported", NOT_SUPPORTED_MESSAGE));
        }
        if machine.state == OFFLINE_STATE {
            return Err(ApiFailure::new(StatusCode::BAD_GATEWAY, "unreachable", "the machine is offline"));
        }
        if key.workload == HOST_WORKLOAD_ID {
            return Ok(());
        }
        let Some(vm) = machine.workloads.iter().find(|w| w.id == key.workload) else {
            return Err(ApiFailure::not_found());
        };
        if vm.state != RUNNING_STATE {
            return Err(ApiFailure::conflict("not_running", "the VM is not running"));
        }
        Ok(())
    }

    pub async fn serve(&self, key: ConsoleKey, operator_name: String, mut socket: WebSocket) {
        if !self.sessions.open(&key, self.clock.now_secs()) {
            let frame = CloseFrame {
                code: CloseReason::VM_UNAVAILABLE.code,
                reason: Cow::Borrowed(CloseReason::VM_UNAVAILABLE.text),
            };
            let _ = socket.send(Message::Close(Some(frame))).await;
            return;
        }
        self.record("console_open", &operator_name, &key, None, None);
        let reason = self.bridge.run(&key, socket).await;
        let seconds = self.sessions.close(&key, self.clock.now_secs());
        self.record("console_close", &operator_name, &key, Some(seconds), Some(reason.text));
    }

    fn record(
        &self,
        action: &str,
        operator_name: &str,
        key: &ConsoleKey,
        seconds: Option<i64>,
        reason: Option<&str>,
    ) {
        let mut detail = HashMap::new();
        let field = if key.workload == HOST_WORKLOAD_ID { "target" } else { "vm" };
        detail.insert(field.to_owned(), key.workload.clone());
        if let Some(secs) = seconds {
            detail.insert("seconds".to_owned(), secs.to_string());
        }
        if let Some(text) = reason {
            detail.insert("reason".to_owned(), text.to_owned());
        }
        let _ = self.audit.record(operator_name, action, Some(&key.machine), &detail, self.clock.now_secs());
    }

    pub fn notify_workload_stopped(&self, machine: &str, workload: &str) {
        self.sessions.request_end(&ConsoleKey::new(machine, workload), CloseReason::VM_STOPPED);
    }

    pub fn notify_workload_deleted(&self, machine: &str, workload: &str) {
        self.sessions.request_end(&ConsoleKey::new(machine, workload), CloseReason::VM_DELETED);
    }

    pub fn machine_removed(&self, machine: &str) {
        self.sessions.request_end_machine(machine, CloseReason::MACHINE_REMOVED);
    }
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/machines/:id/workloads/:workload/terminal", post(issue))
        .route("/api/terminal/:ticket", get(connect))
}

async fn issue(
    State(state): State<AppState>,
    Path((machine, workload)): Path<(String, String)>,
    request: Request,
) -> Result<Response, ApiFailure> {
    let caller = operator_write(&state, request.headers())?;
    let ip = remote_ip(&request);
    limit(&state, "terminal-ticket", &ip, TICKETS_PER_MINUTE, WINDOW_SECS)?;
    if !Ids::is_valid(&machine) || !Ids::is_valid(&workload) {
        return Err(ApiFailure::not_found());
    }
    let ticket = state.terminal.issue_ticket(&caller.name, ConsoleKey::new(machine, workload))?;
    json_response(&TicketReply { ticket, expires_in: TICKET_LIFETIME_SECONDS }, StatusCode::OK)
}

/// Verifies session cookie + Host + Origin BEFORE redeeming the one-time ticket.
async fn connect(
    State(state): State<AppState>,
    Path(ticket): Path<String>,
    headers: HeaderMap,
    ws: Result<WebSocketUpgrade, axum::extract::ws::rejection::WebSocketUpgradeRejection>,
) -> Result<Response, ApiFailure> {
    let caller = operator_read(&state, &headers)?;
    require_origin(&state, &headers)?;
    let ws = ws.map_err(|_| ApiFailure::invalid("websocket upgrade required"))?;
    let Some(key) = state.terminal.redeem(&ticket, &caller.name) else {
        return Err(ApiFailure::not_found());
    };
    let terminal = state.terminal.clone();
    let operator = caller.name;
    Ok(ws
        .max_frame_size(SOCKET_FRAME_BYTES)
        .on_upgrade(move |socket| async move {
            terminal.serve(key, operator, socket).await;
        }))
}
