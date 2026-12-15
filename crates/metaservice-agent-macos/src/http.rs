//! Axum HTTP/WebSocket router for `metaservice-agent-macos` (OpenAPI v1.3.0).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;
use axum::extract::{Path, Query, State, WebSocketUpgrade};
use axum::extract::ws::{Message, WebSocket};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use parking_lot::Mutex;
use serde::Deserialize;

use crate::apfs_storage::scan_storage_root;
use crate::apple_container::ContainerEngine;
use crate::darwin_stats::{collect_stats, read_cpu_brand, read_cpu_cores, read_total_ram_bytes};
use crate::ledger::CommandLedger;
use crate::models::{
    CreateWorkloadRequest, ErrorResponse, ExternalService, FactsResponse, HealthResponse,
    LeaveResponse, SecurityEventsResponse, SshIdentity, StorageScanResponse, UpdateRequest,
    AGENT_PLATFORM, CONTRACT_VERSION,
};
use crate::security::{AuthError, AuthGuard, PfBan, SshFileTailSource};
use crate::self_update::validate_macos_update_binary;
use crate::state_files::StateFiles;

pub struct AppState {
    pub started_at: Instant,
    pub engine: Arc<dyn ContainerEngine>,
    pub state_files: StateFiles,
    pub auth: Mutex<AuthGuard>,
    pub ledger: Mutex<CommandLedger>,
    pub pf_ban: Mutex<PfBan>,
    pub ssh_tail: SshFileTailSource,
    pub storage_scan: Mutex<Option<StorageScanResponse>>,
}

impl AppState {
    pub fn new(
        engine: Arc<dyn ContainerEngine>,
        state_files: StateFiles,
        bearer_token: String,
        ssh_log_path: PathBuf,
    ) -> Arc<Self> {
        let saved_cmds = state_files
            .read_json(&state_files.commands_json_path())
            .unwrap_or_default();
        Arc::new(Self {
            started_at: Instant::now(),
            engine,
            state_files,
            auth: Mutex::new(AuthGuard::new(bearer_token)),
            ledger: Mutex::new(CommandLedger::from_vec(saved_cmds)),
            pf_ban: Mutex::new(PfBan::new()),
            ssh_tail: SshFileTailSource::new(ssh_log_path),
            storage_scan: Mutex::new(None),
        })
    }
}

pub fn build_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/v1/health", get(handle_health))
        .route("/v1/facts", get(handle_facts))
        .route("/v1/stats", get(handle_stats))
        .route("/v1/inventory", get(handle_inventory))
        .route("/v1/workloads", get(handle_list_workloads).post(handle_create_workload))
        .route("/v1/workloads/:id", get(handle_get_workload).delete(handle_delete_workload))
        .route("/v1/workloads/:id/start", post(handle_start_workload))
        .route("/v1/workloads/:id/stop", post(handle_stop_workload))
        .route("/v1/commands/:id", get(handle_get_command))
        .route("/v1/storage", get(handle_get_storage))
        .route("/v1/storage/scan", post(handle_scan_storage))
        .route("/v1/images", get(handle_list_images))
        .route("/v1/security/events", get(handle_security_events))
        .route("/v1/security/ban-status", get(handle_ban_status))
        .route("/v1/ssh-identities", get(handle_ssh_identities))
        .route("/v1/external-services", get(handle_external_services))
        .route("/v1/external-services/:name", get(handle_external_service_one))
        .route("/v1/leave", post(handle_leave))
        .route("/v1/update", post(handle_update))
        .route("/v1/host-terminal", get(handle_host_terminal))
        .route("/v1/workloads/:id/terminal", get(handle_workload_terminal))
        .with_state(state)
}

fn require_auth(state: &AppState, headers: &HeaderMap) -> Result<(), Response> {
    let header_val = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok());
    let mut guard = state.auth.lock();
    match guard.verify_bearer(header_val, Utc::now()) {
        Ok(()) => Ok(()),
        Err(AuthError::Unauthorized) => Err(err_resp(StatusCode::UNAUTHORIZED, "unauthorized")),
        Err(AuthError::LockedOut) => Err(err_resp(StatusCode::TOO_MANY_REQUESTS, "auth locked out")),
    }
}

fn err_resp(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, Json(ErrorResponse { error: msg.into() })).into_response()
}

async fn handle_health(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    Json(HealthResponse {
        status: "ok".to_string(),
        contract_version: CONTRACT_VERSION.to_string(),
        platform: AGENT_PLATFORM.to_string(),
        engine: state.engine.engine_name().to_string(),
        uptime_seconds: state.started_at.elapsed().as_secs(),
    })
}

async fn handle_facts(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(r) = require_auth(&state, &headers) {
        return r;
    }
    let hostname = std::env::var("HOSTNAME").unwrap_or_else(|_| "macos-host".to_string());
    Json(FactsResponse {
        hostname,
        platform: AGENT_PLATFORM.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        cpu_brand: read_cpu_brand(),
        cpu_cores: read_cpu_cores(),
        total_ram_bytes: read_total_ram_bytes(),
        total_disk_bytes: 0,
        os_available_disk_gb: 0.0,
        engine: state.engine.engine_name().to_string(),
        contract_version: CONTRACT_VERSION.to_string(),
    })
    .into_response()
}

async fn handle_stats(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(r) = require_auth(&state, &headers) {
        return r;
    }
    Json(collect_stats()).into_response()
}

/// Installed-package inventory for the parent's CVE matcher. Read-only.
async fn handle_inventory(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(r) = require_auth(&state, &headers) {
        return r;
    }
    // Project roots: the user's home, depth-limited in the collector (4 levels).
    let roots: Vec<std::path::PathBuf> = std::env::var_os("HOME")
        .map(|home| vec![std::path::PathBuf::from(home)])
        .unwrap_or_default();
    Json(agent_common::inventory::collect("macos", &roots).await).into_response()
}

async fn handle_list_workloads(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(r) = require_auth(&state, &headers) {
        return r;
    }
    match state.engine.list() {
        Ok(list) => Json(list).into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

async fn handle_create_workload(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<CreateWorkloadRequest>,
) -> Response {
    if let Err(r) = require_auth(&state, &headers) {
        return r;
    }
    let cmd_id = req
        .command_id
        .clone()
        .unwrap_or_else(|| format!("cmd-{}", Utc::now().timestamp_millis()));
    state
        .ledger
        .lock()
        .begin(cmd_id.clone(), "create_workload", Some(req.name.clone()));

    match state.engine.create(&req) {
        Ok(w) => {
            state.ledger.lock().finish(&cmd_id, "succeeded", None);
            let _ = state
                .state_files
                .write_json(&state.state_files.commands_json_path(), &state.ledger.lock().to_vec());
            (StatusCode::CREATED, Json(w)).into_response()
        }
        Err(e) => {
            state
                .ledger
                .lock()
                .finish(&cmd_id, "failed", Some(e.clone()));
            err_resp(StatusCode::BAD_REQUEST, e)
        }
    }
}

async fn handle_get_workload(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(r) = require_auth(&state, &headers) {
        return r;
    }
    match state.engine.inspect(&id) {
        Ok(w) => Json(w).into_response(),
        Err(e) => err_resp(StatusCode::NOT_FOUND, e),
    }
}

async fn handle_delete_workload(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(r) = require_auth(&state, &headers) {
        return r;
    }
    match state.engine.delete(&id) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => err_resp(StatusCode::NOT_FOUND, e),
    }
}

async fn handle_start_workload(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(r) = require_auth(&state, &headers) {
        return r;
    }
    match state.engine.start(&id) {
        Ok(w) => Json(w).into_response(),
        Err(e) => err_resp(StatusCode::NOT_FOUND, e),
    }
}

async fn handle_stop_workload(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(r) = require_auth(&state, &headers) {
        return r;
    }
    match state.engine.stop(&id) {
        Ok(w) => Json(w).into_response(),
        Err(e) => err_resp(StatusCode::NOT_FOUND, e),
    }
}

async fn handle_get_command(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(r) = require_auth(&state, &headers) {
        return r;
    }
    match state.ledger.lock().get(&id).cloned() {
        Some(rec) => Json(rec).into_response(),
        None => err_resp(StatusCode::NOT_FOUND, format!("command not found: {id}")),
    }
}

async fn handle_get_storage(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(r) = require_auth(&state, &headers) {
        return r;
    }
    let cached = state.storage_scan.lock().clone();
    match cached {
        Some(scan) => Json(scan).into_response(),
        None => Json(StorageScanResponse {
            scanned_at: Utc::now().to_rfc3339(),
            total_bytes: 0,
            entries: Vec::new(),
        })
        .into_response(),
    }
}

async fn handle_scan_storage(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(r) = require_auth(&state, &headers) {
        return r;
    }
    let scan = scan_storage_root(state.state_files.root(), 2);
    *state.storage_scan.lock() = Some(scan.clone());
    let _ = state
        .state_files
        .write_json(&state.state_files.storage_json_path(), &scan);
    Json(scan).into_response()
}

async fn handle_list_images(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(r) = require_auth(&state, &headers) {
        return r;
    }
    Json(vec!["ubuntu:24.04", "debian:12", "alpine:3.20"]).into_response()
}

#[derive(Deserialize)]
struct EventsQuery {
    cursor: Option<String>,
}

async fn handle_security_events(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<EventsQuery>,
) -> Response {
    if let Err(r) = require_auth(&state, &headers) {
        return r;
    }
    match state.ssh_tail.read_since(q.cursor.as_deref()) {
        Ok((cursor, events)) => {
            let now = Utc::now();
            let mut pf = state.pf_ban.lock();
            for ev in &events {
                if ev.kind == "ssh_auth_failure" {
                    pf.record_failure(&ev.address, now);
                }
            }
            Json(SecurityEventsResponse { cursor, events }).into_response()
        }
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(Deserialize)]
struct BanQuery {
    address: String,
}

async fn handle_ban_status(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<BanQuery>,
) -> Response {
    if let Err(r) = require_auth(&state, &headers) {
        return r;
    }
    let status = state.pf_ban.lock().ban_status(&q.address, Utc::now());
    Json(status).into_response()
}

async fn handle_ssh_identities(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(r) = require_auth(&state, &headers) {
        return r;
    }
    let list: Vec<SshIdentity> = Vec::new();
    Json(list).into_response()
}

async fn handle_external_services(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if let Err(r) = require_auth(&state, &headers) {
        return r;
    }
    let list: Vec<ExternalService> = Vec::new();
    Json(list).into_response()
}

async fn handle_external_service_one(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(name): Path<String>,
) -> Response {
    if let Err(r) = require_auth(&state, &headers) {
        return r;
    }
    err_resp(StatusCode::NOT_FOUND, format!("external service not found: {name}"))
}

async fn handle_leave(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(r) = require_auth(&state, &headers) {
        return r;
    }
    Json(LeaveResponse {
        status: "accepted".to_string(),
        message: "leave scheduled".to_string(),
    })
    .into_response()
}

async fn handle_update(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<UpdateRequest>,
) -> Response {
    if let Err(r) = require_auth(&state, &headers) {
        return r;
    }
    match validate_macos_update_binary(std::path::Path::new(&req.binary_path), &req.expected_sha256) {
        Ok(sha) => Json(serde_json::json!({
            "status": "validated",
            "sha256": sha,
        }))
        .into_response(),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

async fn handle_host_terminal(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    if let Err(r) = require_auth(&state, &headers) {
        return r;
    }
    ws.on_upgrade(|socket| terminal_echo_session(socket, "host".to_string()))
}

async fn handle_workload_terminal(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    ws: WebSocketUpgrade,
) -> Response {
    if let Err(r) = require_auth(&state, &headers) {
        return r;
    }
    ws.on_upgrade(move |socket| terminal_echo_session(socket, id))
}

async fn terminal_echo_session(mut socket: WebSocket, target: String) {
    let _ = socket
        .send(Message::Text(format!("connected:{target}")))
        .await;
    while let Some(Ok(msg)) = socket.recv().await {
        if let Message::Close(_) = msg {
            break;
        }
        if socket.send(msg).await.is_err() {
            break;
        }
    }
}
