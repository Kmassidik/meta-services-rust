//! Operator routes for unowned Docker, Incus, and Apple services (`ExternalServiceRoutes.swift`).

use super::service::ExternalAction;
use crate::http::{json_response, limit, operator_read, operator_write, remote_ip, ApiFailure};
use crate::state::AppState;
use axum::extract::{Path, Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use axum::Router;
use root_core::Ids;
use root_store::CommandRow;
use serde::Serialize;

pub const READS_PER_MINUTE: usize = 120;
pub const ACTIONS_PER_MINUTE: usize = 60;
const WINDOW_SECS: f64 = 60.0;

#[derive(Serialize)]
struct CommandReply {
    command: CommandRow,
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/machines/:id/external-services", get(list))
        .route("/api/machines/:id/external-services/:service/start", post(start))
        .route("/api/machines/:id/external-services/:service/stop", post(stop))
        .route("/api/machines/:id/external-services/:service/restart", post(restart))
}

async fn list(
    State(state): State<AppState>,
    Path(machine): Path<String>,
    request: Request,
) -> Result<Response, ApiFailure> {
    let _caller = operator_read(&state, request.headers())?;
    let ip = remote_ip(&request);
    limit(&state, "external-services-read", &ip, READS_PER_MINUTE, WINDOW_SECS)?;
    if !Ids::is_valid(&machine) {
        return Err(ApiFailure::not_found());
    }
    let found = state.external_services.list(&machine).await?;
    json_response(&found, StatusCode::OK)
}

async fn start(
    State(state): State<AppState>,
    Path((machine, service)): Path<(String, String)>,
    request: Request,
) -> Result<Response, ApiFailure> {
    act(state, machine, service, request, ExternalAction::Start).await
}

async fn stop(
    State(state): State<AppState>,
    Path((machine, service)): Path<(String, String)>,
    request: Request,
) -> Result<Response, ApiFailure> {
    act(state, machine, service, request, ExternalAction::Stop).await
}

async fn restart(
    State(state): State<AppState>,
    Path((machine, service)): Path<(String, String)>,
    request: Request,
) -> Result<Response, ApiFailure> {
    act(state, machine, service, request, ExternalAction::Restart).await
}

async fn act(
    state: AppState,
    machine: String,
    service: String,
    request: Request,
    action: ExternalAction,
) -> Result<Response, ApiFailure> {
    let caller = operator_write(&state, request.headers())?;
    let ip = remote_ip(&request);
    limit(&state, "external-service-act", &ip, ACTIONS_PER_MINUTE, WINDOW_SECS)?;
    if !Ids::is_valid(&machine) {
        return Err(ApiFailure::not_found());
    }
    let decoded = percent_decode(&service).ok_or_else(ApiFailure::not_found)?;
    let command = state.external_services.act(&caller.name, &machine, &decoded, action).await?;
    json_response(&CommandReply { command }, StatusCode::ACCEPTED)
}

fn percent_decode(raw: &str) -> Option<String> {
    let mut out = Vec::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok()?;
            let val = u8::from_str_radix(hex, 16).ok()?;
            out.push(val);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).ok()
}
