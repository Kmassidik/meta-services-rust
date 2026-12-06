//! The bundle registry for operators, the download for Agents, and the link that opens a chat
//! (`ChatBundle/BundleRoutes.swift`).

use crate::http::{
    bearer_or_refuse, json_response, limit, operator_read, operator_write, read_body, refuse_bad_token,
    remote_ip, ApiFailure,
};
use crate::state::AppState;
use axum::body::Body;
use axum::extract::{Path, Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use axum::Router;
use ms_core::Tokens;
use root_core::{Ids, IPv4, StrictObject};
use root_store::{BundleError, MachineError};
use serde_json::json;
use std::collections::HashMap;

pub const DOWNLOADS_PER_MINUTE: usize = 60;
pub const ACTIONS_PER_MINUTE: usize = 30;
const WINDOW_SECS: f64 = 60.0;
pub const BUNDLE_SHA256_HEADER: &str = "x-bundle-sha256";

pub fn operator_router() -> Router<AppState> {
    Router::new()
        .route("/api/bundles", get(overview))
        .route("/api/bundles/pin", post(pin))
        .route("/api/bundles/rollback", post(rollback))
        .route("/api/machines/:id/bundle/install", post(install))
        .route("/api/machines/:id/bundle/uninstall", post(uninstall))
        .route("/api/chat-link", get(chat_link))
}

pub fn agent_router() -> Router<AppState> {
    Router::new().route("/v1/bundles/:version/:platform", get(download))
}

fn is_valid_platform(platform: &str) -> bool {
    matches!(
        platform,
        "noarch"
            | "macos-arm64"
            | "macos-aarch64"
            | "macos-x86_64"
            | "linux-arm64"
            | "linux-aarch64"
            | "linux-x86_64"
    )
}

fn parse_pin_version(body: &[u8]) -> Result<String, ApiFailure> {
    let obj = StrictObject::from_slice(body, &["version"])?;
    let text = obj.string("version", None, 5, 16)?;
    if !Ids::is_semver(&text) {
        return Err(ApiFailure::invalid("version must look like 1.2.3"));
    }
    Ok(text)
}

fn parse_install_target(body: &[u8]) -> Result<Option<String>, ApiFailure> {
    let slice = if body.is_empty() { b"{}" } else { body };
    let obj = StrictObject::from_slice(slice, &["workload"])?;
    if !obj.has("workload") {
        return Ok(None);
    }
    Ok(Some(obj.id("workload")?))
}

async fn overview(State(state): State<AppState>, request: Request) -> Result<Response, ApiFailure> {
    let _caller = operator_read(&state, request.headers())?;
    let reply = state.bundles.overview(state.now())?;
    json_response(&reply, StatusCode::OK)
}

async fn pin(State(state): State<AppState>, request: Request) -> Result<Response, ApiFailure> {
    let caller = operator_write(&state, request.headers())?;
    let (parts, body) = request.into_parts();
    let bytes = read_body(&parts.headers, body).await?;
    let version = parse_pin_version(&bytes)?;
    let now = state.now();
    match state.bundles.pin(&version, &caller.name, now) {
        Ok(()) => {}
        Err(BundleError::UnknownVersion) => return Err(ApiFailure::not_found()),
        Err(BundleError::Database(err)) => return Err(ApiFailure::from(err)),
        Err(_) => return Err(ApiFailure::internal()),
    }
    state.audit.record(&caller.name, "bundle.pin", Some(&version), &HashMap::new(), now)?;
    let reply = state.bundles.overview(now)?;
    json_response(&reply, StatusCode::OK)
}

async fn rollback(State(state): State<AppState>, request: Request) -> Result<Response, ApiFailure> {
    let caller = operator_write(&state, request.headers())?;
    let now = state.now();
    let version = match state.bundles.rollback(&caller.name, now) {
        Ok(v) => v,
        Err(BundleError::NothingToRollBackTo) => {
            return Err(ApiFailure::conflict("nothing_to_roll_back_to", "no earlier version was pinned"))
        }
        Err(BundleError::Database(err)) => return Err(ApiFailure::from(err)),
        Err(_) => return Err(ApiFailure::internal()),
    };
    state.audit.record(&caller.name, "bundle.rollback", Some(&version), &HashMap::new(), now)?;
    let reply = state.bundles.overview(now)?;
    json_response(&reply, StatusCode::OK)
}

async fn install(
    State(state): State<AppState>,
    Path(machine): Path<String>,
    request: Request,
) -> Result<Response, ApiFailure> {
    let caller = operator_write(&state, request.headers())?;
    let ip = remote_ip(&request);
    limit(&state, "bundle-install", &ip, ACTIONS_PER_MINUTE, WINDOW_SECS)?;
    if !Ids::is_valid(&machine) {
        return Err(ApiFailure::not_found());
    }
    let (parts, body) = request.into_parts();
    let bytes = read_body(&parts.headers, body).await?;
    let workload = parse_install_target(&bytes)?;
    let command = state.bundle_installer.install_bundle(&caller.name, &machine, workload.as_deref()).await?;
    json_response(&json!({ "command": command }), StatusCode::ACCEPTED)
}

async fn uninstall(
    State(state): State<AppState>,
    Path(machine): Path<String>,
    request: Request,
) -> Result<Response, ApiFailure> {
    let caller = operator_write(&state, request.headers())?;
    let ip = remote_ip(&request);
    limit(&state, "bundle-install", &ip, ACTIONS_PER_MINUTE, WINDOW_SECS)?;
    if !Ids::is_valid(&machine) {
        return Err(ApiFailure::not_found());
    }
    let (parts, body) = request.into_parts();
    let bytes = read_body(&parts.headers, body).await?;
    let workload = parse_install_target(&bytes)?;
    let command = state.bundle_installer.uninstall_bundle(&caller.name, &machine, workload.as_deref()).await?;
    json_response(&json!({ "command": command }), StatusCode::ACCEPTED)
}

fn query_value(uri: &axum::http::Uri, key: &str) -> Option<String> {
    let raw = uri.query()?;
    url::form_urlencoded::parse(raw.as_bytes())
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
}

fn chat_host(state: &AppState, machine: &str, workload: Option<&str>) -> Result<Option<String>, ApiFailure> {
    let summary = match state.machines.get(machine, state.now()) {
        Ok(s) => s,
        Err(MachineError::NotFound) => return Err(ApiFailure::not_found()),
        Err(MachineError::Database(e)) => return Err(ApiFailure::from(e)),
        Err(_) => return Err(ApiFailure::internal()),
    };
    let Some(wl_id) = workload else {
        return Ok(summary.ip);
    };
    Ok(summary.workloads.into_iter().find(|w| w.id == wl_id).and_then(|w| w.address))
}

async fn chat_link(State(state): State<AppState>, request: Request) -> Result<Response, ApiFailure> {
    let caller = operator_read(&state, request.headers())?;
    let Some(machine) = query_value(request.uri(), "machine").filter(|m| Ids::is_valid(m)) else {
        return Err(ApiFailure::not_found());
    };
    let workload = query_value(request.uri(), "workload");
    if workload.as_deref().is_some_and(|w| !Ids::is_valid(w)) {
        return Err(ApiFailure::not_found());
    }
    let target = match &workload {
        Some(wl) => format!("{machine}/{wl}"),
        None => machine.clone(),
    };
    let Some((sealed_key, port)) = state.chat_access.get(&target)? else {
        return Err(ApiFailure::not_found());
    };
    let Some(host) = chat_host(&state, &machine, workload.as_deref())? else {
        return Err(ApiFailure::not_found());
    };
    if !IPv4::is_loopback_or_private(&host) {
        return Err(ApiFailure::not_found());
    }
    let key = state.secret_box.open(&sealed_key).map_err(|_| ApiFailure::internal())?;
    state.audit.record(&caller.name, "chat.link", Some(&target), &HashMap::new(), state.now())?;
    json_response(&json!({ "url": format!("http://{host}:{port}/#k={key}") }), StatusCode::OK)
}

async fn download(
    State(state): State<AppState>,
    Path((version, platform)): Path<(String, String)>,
    request: Request,
) -> Result<Response, ApiFailure> {
    let ip = remote_ip(&request);
    let token = bearer_or_refuse(&state, request.headers(), &ip)?;
    let hash = Tokens::sha256_hex(&token);
    if state.machines.authenticate(&hash)?.is_none() {
        return Err(refuse_bad_token(&state, &ip));
    }
    state.bundles.rescan(state.now())?;
    if !Ids::is_semver(&version) || !is_valid_platform(&platform) {
        return Err(ApiFailure::not_found());
    }
    let Some((sha256, path)) = state.bundles.find(&version, &platform)? else {
        return Err(ApiFailure::not_found());
    };
    let data = tokio::fs::read(&path).await.map_err(|_| ApiFailure::not_found())?;
    let mut response = Response::new(Body::from(data));
    *response.status_mut() = StatusCode::OK;
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static("application/gzip"));
    if let Ok(val) = HeaderValue::from_str(&sha256) {
        response.headers_mut().insert(BUNDLE_SHA256_HEADER, val);
    }
    Ok(response)
}
