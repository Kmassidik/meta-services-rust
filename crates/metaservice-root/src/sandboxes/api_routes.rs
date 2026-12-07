//! Public E2B-compatible Sandboxes API routes (`/v2/sandboxes`, `/sandboxes/:id/*`).

use crate::http::{read_body, JSON_TYPE};
use crate::sandboxes::auth::{
    authenticate_api_key, SandboxApiError, CHANGES_PER_MINUTE, CREATES_PER_MINUTE,
};
use crate::state::AppState;
use axum::body::Body;
use axum::extract::{Path, Query, Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use axum::Router;
use serde::Deserialize;
use serde_json::Value;

const DEFAULT_LIST_LIMIT: usize = 100;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/v2/sandboxes", post(create).get(list))
        .route("/sandboxes/:id", get(detail).delete(remove))
        .route("/sandboxes/:id/timeout", post(set_timeout))
        .route("/sandboxes/:id/pause", post(pause))
        .route("/sandboxes/:id/metrics", get(metrics))
        .route("/v2/sandboxes/:id/connect", post(connect))
        .route("/v2/sandboxes/:id/ports", post(expose_port))
}

#[derive(Deserialize, Default)]
struct CreateBody {
    #[serde(rename = "templateID")]
    template_id: Option<String>,
    template: Option<String>,
    timeout: Option<i64>,
    #[serde(rename = "cpuCount")]
    cpu_count: Option<i64>,
    #[serde(rename = "memoryMB")]
    memory_mb: Option<i64>,
    #[serde(rename = "diskSizeMB")]
    disk_size_mb: Option<i64>,
}

async fn create(State(state): State<AppState>, request: Request) -> Response {
    match create_inner(state, request).await {
        Ok(resp) => resp,
        Err(err) => err.into_response(),
    }
}

async fn create_inner(state: AppState, request: Request) -> Result<Response, SandboxApiError> {
    let key = authenticate_api_key(&state, &request)?;
    limit_key(&state, "sandboxcreate", &key.id, CREATES_PER_MINUTE)?;
    let (parts, req_body) = request.into_parts();
    let bytes = read_body(&parts.headers, req_body).await.map_err(|_| SandboxApiError::invalid("body too large"))?;
    let body: CreateBody = if bytes.is_empty() {
        CreateBody::default()
    } else {
        serde_json::from_slice(&bytes).map_err(|_| SandboxApiError::invalid("invalid JSON body"))?
    };
    let template = body.template_id.as_deref().or(body.template.as_deref());
    let created = state
        .sandboxes
        .create_sandbox(&key, template, body.timeout, body.cpu_count, body.memory_mb, body.disk_size_mb)
        .await?;
    Ok(json_resp(StatusCode::CREATED, &created))
}

#[derive(Deserialize)]
struct ListQuery {
    limit: Option<usize>,
}

async fn list(
    State(state): State<AppState>,
    Query(query): Query<ListQuery>,
    request: Request,
) -> Response {
    let key = match authenticate_api_key(&state, &request) {
        Ok(k) => k,
        Err(err) => return err.into_response(),
    };
    let limit = query.limit.unwrap_or(DEFAULT_LIST_LIMIT);
    match state.sandboxes.list_team_sandboxes(&key.team, limit) {
        Ok(val) => json_resp(StatusCode::OK, &val),
        Err(err) => err.into_response(),
    }
}

async fn detail(
    State(state): State<AppState>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    let key = match authenticate_api_key(&state, &request) {
        Ok(k) => k,
        Err(err) => return err.into_response(),
    };
    match state.sandboxes.detail(&key.team, &id) {
        Ok(val) => json_resp(StatusCode::OK, &val),
        Err(err) => err.into_response(),
    }
}

async fn remove(
    State(state): State<AppState>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    match remove_inner(state, id, request).await {
        Ok(()) => empty_resp(StatusCode::NO_CONTENT),
        Err(err) => err.into_response(),
    }
}

async fn remove_inner(state: AppState, id: String, request: Request) -> Result<(), SandboxApiError> {
    let key = authenticate_api_key(&state, &request)?;
    limit_key(&state, "sandboxchange", &key.id, CHANGES_PER_MINUTE)?;
    state.sandboxes.remove(&key.team, &id).await
}

#[derive(Deserialize)]
struct TimeoutBody {
    timeout: i64,
}

async fn set_timeout(
    State(state): State<AppState>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    match set_timeout_inner(state, id, request).await {
        Ok(()) => empty_resp(StatusCode::NO_CONTENT),
        Err(err) => err.into_response(),
    }
}

async fn set_timeout_inner(
    state: AppState,
    id: String,
    request: Request,
) -> Result<(), SandboxApiError> {
    let key = authenticate_api_key(&state, &request)?;
    limit_key(&state, "sandboxchange", &key.id, CHANGES_PER_MINUTE)?;
    let (parts, req_body) = request.into_parts();
    let bytes = read_body(&parts.headers, req_body).await.map_err(|_| SandboxApiError::invalid("body too large"))?;
    let body: TimeoutBody =
        serde_json::from_slice(&bytes).map_err(|_| SandboxApiError::invalid("timeout is required"))?;
    state.sandboxes.set_timeout(&key.team, &id, body.timeout).await
}

async fn pause(
    State(state): State<AppState>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    match pause_inner(state, id, request).await {
        Ok(()) => empty_resp(StatusCode::NO_CONTENT),
        Err(err) => err.into_response(),
    }
}

async fn pause_inner(state: AppState, id: String, request: Request) -> Result<(), SandboxApiError> {
    let key = authenticate_api_key(&state, &request)?;
    limit_key(&state, "sandboxchange", &key.id, CHANGES_PER_MINUTE)?;
    state.sandboxes.pause(&key.team, &id).await
}

#[derive(Deserialize)]
struct MetricsQuery {
    start: Option<i64>,
    end: Option<i64>,
}

async fn metrics(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<MetricsQuery>,
    request: Request,
) -> Response {
    let key = match authenticate_api_key(&state, &request) {
        Ok(k) => k,
        Err(err) => return err.into_response(),
    };
    match state.sandboxes.metrics(&key.team, &id, query.start, query.end).await {
        Ok(val) => json_resp(StatusCode::OK, &val),
        Err(err) => err.into_response(),
    }
}

#[derive(Deserialize, Default)]
struct ConnectBody {
    timeout: Option<i64>,
}

async fn connect(
    State(state): State<AppState>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    match connect_inner(state, id, request).await {
        Ok((val, resumed)) => {
            let status = if resumed { StatusCode::CREATED } else { StatusCode::OK };
            json_resp(status, &val)
        }
        Err(err) => err.into_response(),
    }
}

async fn connect_inner(
    state: AppState,
    id: String,
    request: Request,
) -> Result<(Value, bool), SandboxApiError> {
    let key = authenticate_api_key(&state, &request)?;
    limit_key(&state, "sandboxchange", &key.id, CHANGES_PER_MINUTE)?;
    let (parts, req_body) = request.into_parts();
    let bytes = read_body(&parts.headers, req_body).await.map_err(|_| SandboxApiError::invalid("body too large"))?;
    let body: ConnectBody = if bytes.is_empty() {
        ConnectBody::default()
    } else {
        serde_json::from_slice(&bytes).map_err(|_| SandboxApiError::invalid("invalid JSON body"))?
    };
    state.sandboxes.connect(&key.team, &id, body.timeout).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExposePortBody {
    port: i64,
}

async fn expose_port(
    State(state): State<AppState>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    match expose_port_inner(state, id, request).await {
        Ok((val, created)) => {
            let status = if created { StatusCode::CREATED } else { StatusCode::OK };
            json_resp(status, &val)
        }
        Err(err) => err.into_response(),
    }
}

async fn expose_port_inner(
    state: AppState,
    id: String,
    request: Request,
) -> Result<(Value, bool), SandboxApiError> {
    let key = authenticate_api_key(&state, &request)?;
    limit_key(&state, "sandboxchange", &key.id, CHANGES_PER_MINUTE)?;
    let (parts, req_body) = request.into_parts();
    let bytes = read_body(&parts.headers, req_body).await.map_err(|_| SandboxApiError::invalid("body too large"))?;
    let body: ExposePortBody =
        serde_json::from_slice(&bytes).map_err(|_| SandboxApiError::invalid("port is required"))?;
    state.sandboxes.expose_port(&key.team, &id, body.port)
}

fn limit_key(state: &AppState, bucket: &str, key_id: &str, max: usize) -> Result<(), SandboxApiError> {
    let key = format!("{bucket}:{key_id}");
    if !state.throttle.allow(&key, max, 60.0) {
        return Err(SandboxApiError::too_many());
    }
    Ok(())
}

fn json_resp(status: StatusCode, val: &Value) -> Response {
    let bytes = serde_json::to_vec(val).unwrap_or_else(|_| b"{}".to_vec());
    let mut resp = Response::new(Body::from(bytes));
    *resp.status_mut() = status;
    resp.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(JSON_TYPE));
    resp
}

fn empty_resp(status: StatusCode) -> Response {
    let mut resp = Response::new(Body::empty());
    *resp.status_mut() = status;
    resp
}
