//! Operator panel routes for Sandboxes (`/api/sandboxes/*`), behind operator session + CSRF guards.

use crate::http::{
    json_response, limit, operator_read, operator_write, read_body, remote_ip, ApiFailure,
};
use crate::state::AppState;
use axum::body::Body;
use axum::extract::{Path, Query, Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{delete, get, post};
use axum::Router;
use serde::Deserialize;

const READS_PER_MINUTE: usize = 240;
const CHANGES_PER_MINUTE: usize = 60;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/sandboxes/keys", get(list_keys).post(create_key))
        .route("/api/sandboxes/keys/:id", delete(revoke_key))
        .route("/api/sandboxes/usage", get(usage))
        .route("/api/sandboxes", get(list_sandboxes))
        .route("/api/sandboxes/:id/kill", post(kill_sandbox))
        .route("/api/sandboxes/:id/pause", post(pause_sandbox))
}

async fn list_keys(State(state): State<AppState>, request: Request) -> Result<Response, ApiFailure> {
    let _ = operator_read(&state, request.headers())?;
    limit(&state, "sandbox-panel-read", &remote_ip(&request), READS_PER_MINUTE, 60.0)?;
    let val = state.sandboxes.list_keys_panel().map_err(|_| ApiFailure::internal())?;
    json_response(&val, StatusCode::OK)
}

#[derive(Deserialize, Default)]
struct NewKeyBody {
    team_name: Option<String>,
}

async fn create_key(State(state): State<AppState>, request: Request) -> Result<Response, ApiFailure> {
    let caller = operator_write(&state, request.headers())?;
    limit(&state, "sandbox-panel-change", &remote_ip(&request), CHANGES_PER_MINUTE, 60.0)?;
    let (parts, req_body) = request.into_parts();
    let bytes = read_body(&parts.headers, req_body).await?;
    let body: NewKeyBody = if bytes.is_empty() {
        NewKeyBody::default()
    } else {
        serde_json::from_slice(&bytes).map_err(|_| ApiFailure::invalid("invalid JSON"))?
    };
    let made = state
        .sandboxes
        .make_key_panel(body.team_name.as_deref(), &caller.name)
        .map_err(|_| ApiFailure::internal())?;
    json_response(&made, StatusCode::CREATED)
}

async fn revoke_key(
    State(state): State<AppState>,
    Path(id): Path<String>,
    request: Request,
) -> Result<Response, ApiFailure> {
    let caller = operator_write(&state, request.headers())?;
    limit(&state, "sandbox-panel-change", &remote_ip(&request), CHANGES_PER_MINUTE, 60.0)?;
    let found = state
        .sandboxes
        .revoke_key_panel(&id, &caller.name)
        .map_err(|_| ApiFailure::internal())?;
    if !found {
        return Err(ApiFailure::not_found());
    }
    Ok(no_content())
}

async fn list_sandboxes(
    State(state): State<AppState>,
    request: Request,
) -> Result<Response, ApiFailure> {
    let _ = operator_read(&state, request.headers())?;
    limit(&state, "sandbox-panel-read", &remote_ip(&request), READS_PER_MINUTE, 60.0)?;
    let val = state.sandboxes.list_sandboxes_panel().map_err(|_| ApiFailure::internal())?;
    json_response(&val, StatusCode::OK)
}

async fn kill_sandbox(
    State(state): State<AppState>,
    Path(id): Path<String>,
    request: Request,
) -> Result<Response, ApiFailure> {
    let caller = operator_write(&state, request.headers())?;
    limit(&state, "sandbox-panel-change", &remote_ip(&request), CHANGES_PER_MINUTE, 60.0)?;
    let found = state
        .sandboxes
        .kill_sandbox_panel(&id, &caller.name)
        .await
        .map_err(|_| ApiFailure::internal())?;
    if !found {
        return Err(ApiFailure::not_found());
    }
    Ok(no_content())
}

async fn pause_sandbox(
    State(state): State<AppState>,
    Path(id): Path<String>,
    request: Request,
) -> Result<Response, ApiFailure> {
    let caller = operator_write(&state, request.headers())?;
    limit(&state, "sandbox-panel-change", &remote_ip(&request), CHANGES_PER_MINUTE, 60.0)?;
    let found = state
        .sandboxes
        .pause_sandbox_panel(&id, &caller.name)
        .await
        .map_err(|_| ApiFailure::internal())?;
    if !found {
        return Err(ApiFailure::not_found());
    }
    Ok(no_content())
}

#[derive(Deserialize)]
struct UsageQuery {
    days: Option<i64>,
}

async fn usage(
    State(state): State<AppState>,
    Query(query): Query<UsageQuery>,
    request: Request,
) -> Result<Response, ApiFailure> {
    let _ = operator_read(&state, request.headers())?;
    limit(&state, "sandbox-panel-read", &remote_ip(&request), READS_PER_MINUTE, 60.0)?;
    let val = state.sandboxes.usage_panel(query.days).map_err(|_| ApiFailure::internal())?;
    json_response(&val, StatusCode::OK)
}

fn no_content() -> Response {
    let mut resp = Response::new(Body::empty());
    *resp.status_mut() = StatusCode::NO_CONTENT;
    resp
}
