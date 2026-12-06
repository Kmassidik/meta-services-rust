//! Allow-listed `/api/join-share/*` routes (`JoinShare/JoinShareRoutes.swift`).

pub mod hub;

pub use hub::{JoinShareFailure, JoinShareHub, JoinShareReply};

use crate::http::{json_response, operator_read, operator_write, ApiFailure, OperatorCaller, JSON_TYPE};
use crate::state::AppState;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::Response;
use axum::routing::{delete, get, post};
use axum::Router;
use root_core::{JoinShareMatch, JoinShareRules};
use serde::Serialize;
use std::collections::HashMap;

#[derive(Serialize)]
struct JoinShareStatus {
    configured: bool,
    reachable: bool,
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/join-share/status", get(status))
        .route("/api/join-share/supported", get(read))
        .route("/api/join-share/pending", get(read))
        .route("/api/join-share/peers", get(read))
        .route("/api/join-share/links", post(write))
        .route("/api/join-share/pending/:id/approve", post(write))
        .route("/api/join-share/pending/:id/refuse", post(write))
        .route("/api/join-share/peers/:name", delete(write))
}

async fn status(State(state): State<AppState>, request: Request) -> Result<Response, ApiFailure> {
    let _caller = operator_read(&state, request.headers())?;
    let configured = state.join_share.is_configured();
    let reachable = if configured {
        state.join_share.is_reachable().await
    } else {
        false
    };
    json_response(&JoinShareStatus { configured, reachable }, StatusCode::OK)
}

async fn read(State(state): State<AppState>, request: Request) -> Result<Response, ApiFailure> {
    let _caller = operator_read(&state, request.headers())?;
    forward(&state, request, None).await
}

async fn write(State(state): State<AppState>, request: Request) -> Result<Response, ApiFailure> {
    let caller = operator_write(&state, request.headers())?;
    forward(&state, request, Some(caller)).await
}

async fn read_hub_body(headers: &axum::http::HeaderMap, body: Body) -> Result<Vec<u8>, ApiFailure> {
    let declared = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<usize>().ok());
    if declared.is_some_and(|size| size > JoinShareRules::MAX_BODY_BYTES) {
        return Err(ApiFailure::too_large());
    }
    let bytes = axum::body::to_bytes(body, JoinShareRules::MAX_BODY_BYTES)
        .await
        .map_err(|_| ApiFailure::too_large())?;
    if !JoinShareRules::is_forwardable_body(&bytes) {
        return Err(ApiFailure::invalid("the body must be one JSON object"));
    }
    Ok(bytes.to_vec())
}

fn pass_through(reply: JoinShareReply) -> Response {
    let status = StatusCode::from_u16(reply.status).unwrap_or(StatusCode::BAD_GATEWAY);
    let mut response = Response::new(Body::from(reply.body));
    *response.status_mut() = status;
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(JSON_TYPE));
    response
}

fn refusal(status: StatusCode, code: &str) -> Response {
    let body = format!("{{\"error\":\"{code}\"}}").into_bytes();
    pass_through(JoinShareReply { status: status.as_u16(), body })
}

async fn forward(
    state: &AppState,
    request: Request,
    caller: Option<OperatorCaller>,
) -> Result<Response, ApiFailure> {
    let method = request.method().as_str().to_owned();
    let path = request.uri().path().to_owned();
    let Some(JoinShareMatch::Hub(call)) = JoinShareRules::match_route(&method, &path) else {
        return Err(ApiFailure::not_found());
    };
    if !state.join_share.is_configured() {
        return Ok(refusal(StatusCode::NOT_FOUND, "not_configured"));
    }
    let (parts, body) = request.into_parts();
    let body_bytes = if call.method == "POST" {
        Some(read_hub_body(&parts.headers, body).await?)
    } else {
        None
    };
    let reply = match state
        .join_share
        .send(&call.method, &call.hub_path, body_bytes.as_deref())
        .await
    {
        Ok(r) => r,
        Err(_) => return Ok(refusal(StatusCode::BAD_GATEWAY, "hub_unreachable")),
    };
    if let (Some(caller), Some(action)) = (caller, call.audit_action) {
        let target = call
            .audit_target
            .or_else(|| Some(JoinShareRules::link_target(body_bytes.as_deref().unwrap_or(&[]))));
        let mut detail = HashMap::new();
        detail.insert("status".to_owned(), reply.status.to_string());
        state.audit.record(&caller.name, &action, target.as_deref(), &detail, state.now())?;
    }
    Ok(pass_through(reply))
}
