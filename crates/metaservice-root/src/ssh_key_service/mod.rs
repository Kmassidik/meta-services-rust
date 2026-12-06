//! SSH key routes and host SSH identity passthrough (`SshKeys/SshKeyRoutes.swift` + `SshIdentityRoutes.swift`).

pub mod applier;
pub mod service;

pub use applier::SshKeyApplier;
pub use service::{SshConnectView, SshKeyService, SshKeyView};

use crate::agent_client::AgentCall;
use crate::http::{
    json_response, limit, operator_read, operator_write, read_body, remote_ip, ApiFailure, JSON_TYPE,
};
use crate::state::AppState;
use axum::body::Body;
use axum::extract::{Path, Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::Response;
use axum::routing::{delete, get, post};
use axum::Router;
use root_core::{Ids, StrictObject};
use root_store::MachineError;
use std::time::Duration;

pub const READS_PER_MINUTE: usize = 120;
pub const CHANGES_PER_MINUTE: usize = 30;
pub const IDENTITY_READS_PER_MINUTE: usize = 60;
pub const MAX_PASTED_CHARS: usize = 4096;
pub const IDENTITY_TIMEOUT_SECS: u64 = 10;
pub const IDENTITY_MAX_BYTES: usize = 256 * 1024;
pub const IDENTITY_HELPER_PATH: &str = "/v1/ssh-identities";
const OFFLINE_STATE: &str = "offline";
const WINDOW_SECS: f64 = 60.0;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/machines/:id/workloads/:workload/ssh-keys", get(list).post(add))
        .route("/api/machines/:id/workloads/:workload/ssh-keys/retry", post(retry))
        .route("/api/machines/:id/workloads/:workload/ssh-keys/:key", delete(remove))
        .route("/api/machines/:id/ssh-identities", get(identities))
}

fn unreachable() -> ApiFailure {
    ApiFailure::new(StatusCode::BAD_GATEWAY, "machine_unreachable", "the machine could not be reached")
}

/// Validates helper JSON and passes it through unchanged so no key material is ever added.
pub fn passthrough_json(data: Vec<u8>) -> Result<Response, ApiFailure> {
    if serde_json::from_slice::<serde_json::Value>(&data).is_err() {
        return Err(unreachable());
    }
    let mut response = Response::new(Body::from(data));
    *response.status_mut() = StatusCode::OK;
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(JSON_TYPE));
    Ok(response)
}

async fn list(
    State(state): State<AppState>,
    Path((machine, workload)): Path<(String, String)>,
    request: Request,
) -> Result<Response, ApiFailure> {
    let _caller = operator_read(&state, request.headers())?;
    let ip = remote_ip(&request);
    limit(&state, "ssh-keys-read", &ip, READS_PER_MINUTE, WINDOW_SECS)?;
    if !Ids::is_valid(&machine) || !Ids::is_valid(&workload) {
        return Err(ApiFailure::not_found());
    }
    let view = state.ssh_keys.view(&machine, &workload)?;
    json_response(&view, StatusCode::OK)
}

async fn add(
    State(state): State<AppState>,
    Path((machine, workload)): Path<(String, String)>,
    request: Request,
) -> Result<Response, ApiFailure> {
    let caller = operator_write(&state, request.headers())?;
    let ip = remote_ip(&request);
    limit(&state, "ssh-keys-change", &ip, CHANGES_PER_MINUTE, WINDOW_SECS)?;
    if !Ids::is_valid(&machine) || !Ids::is_valid(&workload) {
        return Err(ApiFailure::not_found());
    }
    let (parts, body) = request.into_parts();
    let bytes = read_body(&parts.headers, body).await?;
    let obj = StrictObject::from_slice(&bytes, &["public_key"])?;
    let pasted = obj.string("public_key", None, 1, MAX_PASTED_CHARS)?;
    let view = state.ssh_keys.add(&caller.name, &machine, &workload, &pasted)?;
    json_response(&view, StatusCode::CREATED)
}

async fn remove(
    State(state): State<AppState>,
    Path((machine, workload, key)): Path<(String, String, String)>,
    request: Request,
) -> Result<Response, ApiFailure> {
    let caller = operator_write(&state, request.headers())?;
    let ip = remote_ip(&request);
    limit(&state, "ssh-keys-change", &ip, CHANGES_PER_MINUTE, WINDOW_SECS)?;
    if !Ids::is_valid(&machine) || !Ids::is_valid(&workload) || !Ids::is_valid(&key) {
        return Err(ApiFailure::not_found());
    }
    let view = state.ssh_keys.remove(&caller.name, &machine, &workload, &key)?;
    json_response(&view, StatusCode::OK)
}

async fn retry(
    State(state): State<AppState>,
    Path((machine, workload)): Path<(String, String)>,
    request: Request,
) -> Result<Response, ApiFailure> {
    let caller = operator_write(&state, request.headers())?;
    let ip = remote_ip(&request);
    limit(&state, "ssh-keys-change", &ip, CHANGES_PER_MINUTE, WINDOW_SECS)?;
    if !Ids::is_valid(&machine) || !Ids::is_valid(&workload) {
        return Err(ApiFailure::not_found());
    }
    let view = state.ssh_keys.retry(&caller.name, &machine, &workload)?;
    json_response(&view, StatusCode::OK)
}

async fn identities(
    State(state): State<AppState>,
    Path(id): Path<String>,
    request: Request,
) -> Result<Response, ApiFailure> {
    let _caller = operator_read(&state, request.headers())?;
    let ip = remote_ip(&request);
    limit(&state, "machine-ssh-identities", &ip, IDENTITY_READS_PER_MINUTE, WINDOW_SECS)?;
    if !Ids::is_valid(&id) {
        return Err(ApiFailure::not_found());
    }
    let summary = match state.machines.get(&id, state.now()) {
        Ok(s) => s,
        Err(MachineError::NotFound) => return Err(ApiFailure::not_found()),
        Err(MachineError::Database(e)) => return Err(ApiFailure::from(e)),
        Err(_) => return Err(ApiFailure::internal()),
    };
    if summary.state == OFFLINE_STATE {
        return Err(unreachable());
    }
    let call = AgentCall {
        timeout: Some(Duration::from_secs(IDENTITY_TIMEOUT_SECS)),
        max_bytes: Some(IDENTITY_MAX_BYTES),
        ..Default::default()
    };
    let reply = state
        .agent_client
        .call(&id, "GET", IDENTITY_HELPER_PATH, call)
        .await
        .map_err(|_| unreachable())?;
    if reply.status != 200 {
        return Err(unreachable());
    }
    passthrough_json(reply.data)
}
