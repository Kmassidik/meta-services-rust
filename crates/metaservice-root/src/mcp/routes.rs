//! MCP HTTP routes: public `/mcp` Streamable HTTP endpoint and operator `/api/mcp/*` routes.

use crate::http::{
    json_response, limit, operator_read, operator_write, read_body, remote_ip, ApiFailure,
    JSON_TYPE,
};
use crate::mcp::protocol::{
    origin_allowed, parse_rpc, rpc_error, McpRpcMessage, REQUESTS_PER_MINUTE,
};
use crate::mcp::service::{McpService, DEFAULT_EXPIRY_DAYS, MAX_EXPIRY_DAYS};
use crate::state::AppState;
use axum::body::Body;
use axum::extract::{Path, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::Response;
use axum::routing::{delete, get, patch, post};
use axum::Router;
use root_store::mcp_store::{McpQuotas, McpScope, McpStoreError, McpTokenRules, NewMcpToken};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap};

const VERSION_HEADER: &str = "mcp-protocol-version";
const BEARER_REALM: &str = "Bearer realm=\"metaservice\"";
const BAD_TOKEN_LIMIT: usize = 10;
const BAD_TOKEN_WINDOW_SECS: f64 = 60.0;
const DEFAULT_ACTIVITY_LIMIT: usize = 20;
const WRITES_PER_MINUTE: usize = 60;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/mcp", post(mcp_post).get(mcp_not_allowed).delete(mcp_not_allowed))
        .route("/api/mcp/info", get(info))
        .route("/api/mcp/people", get(list_people).post(add_person))
        .route("/api/mcp/people/:id", patch(change_person))
        .route("/api/mcp/people/:id/disable", post(disable_person))
        .route("/api/mcp/people/:id/enable", post(enable_person))
        .route("/api/mcp/tokens", get(list_tokens).post(create_token))
        .route("/api/mcp/tokens/:id", delete(revoke_token))
        .route("/api/mcp/activity", get(activity))
}

async fn mcp_not_allowed() -> Response {
    let body = r#"{"error":{"code":"method_not_allowed","message":"this endpoint only answers POST: there is no stream and no session"}}"#;
    let mut resp = Response::new(Body::from(body));
    *resp.status_mut() = StatusCode::METHOD_NOT_ALLOWED;
    resp.headers_mut().insert(header::ALLOW, HeaderValue::from_static("POST"));
    resp.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static(JSON_TYPE));
    resp
}

async fn mcp_post(State(state): State<AppState>, request: Request) -> Result<Response, ApiFailure> {
    require_host(request.headers(), &state.config.public_base_url)?;
    let origin = header_str(request.headers(), header::ORIGIN);
    if !origin_allowed(origin, &state.config.public_base_url) {
        return Err(ApiFailure::forbidden("request origin not allowed"));
    }
    let ip = remote_ip(&request);
    let bad_key = format!("badtoken:{ip}");
    if state.throttle.is_full(&bad_key, BAD_TOKEN_LIMIT) {
        return Err(ApiFailure::too_many());
    }
    let bearer = extract_bearer(request.headers());
    let Some(caller) = state.mcp.authenticate(bearer.as_deref()) else {
        let _ = state.throttle.allow(&bad_key, BAD_TOKEN_LIMIT, BAD_TOKEN_WINDOW_SECS);
        return Ok(unauthorized_mcp());
    };
    let rate_key = format!("mcp:{}", caller.token.id);
    if !state.throttle.allow(&rate_key, REQUESTS_PER_MINUTE, 60.0) {
        return Err(ApiFailure::too_many());
    }
    let header_version = request
        .headers()
        .get(VERSION_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let (parts, req_body) = request.into_parts();
    let body = read_body(&parts.headers, req_body).await?;
    match parse_rpc(&body) {
        McpRpcMessage::Invalid { id, code, message } => Ok(raw_json(rpc_error(id, code, message))),
        McpRpcMessage::Notification => Ok(Response::builder().status(StatusCode::ACCEPTED).body(Body::empty()).unwrap_or_else(|_| Response::new(Body::empty()))),
        McpRpcMessage::Request(call) => {
            let reply = state.mcp.dispatch(call, &caller, header_version.as_deref()).await;
            Ok(raw_json(reply))
        }
    }
}

fn require_host(headers: &HeaderMap, public_url: &str) -> Result<(), ApiFailure> {
    let host = header_str(headers, header::HOST).unwrap_or("").trim();
    if host.is_empty() {
        return Err(ApiFailure::forbidden("missing Host header"));
    }
    let candidate = format!("http://{host}");
    if !origin_allowed(Some(&candidate), public_url) {
        return Err(ApiFailure::forbidden("Host header not allowed"));
    }
    Ok(())
}

fn header_str(headers: &HeaderMap, name: header::HeaderName) -> Option<&str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

fn extract_bearer(headers: &HeaderMap) -> Option<String> {
    let raw = header_str(headers, header::AUTHORIZATION)?;
    raw.strip_prefix("Bearer ").map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

fn unauthorized_mcp() -> Response {
    let body = r#"{"error":{"code":"unauthorized","message":"missing, unknown, revoked or expired token, or the person is disabled"}}"#;
    let mut resp = Response::new(Body::from(body));
    *resp.status_mut() = StatusCode::UNAUTHORIZED;
    resp.headers_mut().insert(header::WWW_AUTHENTICATE, HeaderValue::from_static(BEARER_REALM));
    resp.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static(JSON_TYPE));
    resp
}

fn raw_json(bytes: Vec<u8>) -> Response {
    let mut resp = Response::new(Body::from(bytes));
    *resp.status_mut() = StatusCode::OK;
    resp.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static(JSON_TYPE));
    resp
}

// --- Operator routes ---

async fn info(State(state): State<AppState>, request: Request) -> Result<Response, ApiFailure> {
    let _ = operator_read(&state, request.headers())?;
    json_response(&state.mcp.info_view(), StatusCode::OK)
}

async fn list_people(State(state): State<AppState>, request: Request) -> Result<Response, ApiFailure> {
    let _ = operator_read(&state, request.headers())?;
    let list = state.mcp.people.list().map_err(|_| ApiFailure::internal())?;
    let views: Vec<Value> = list.iter().map(|p| state.mcp.person_view(p)).collect();
    json_response(&json!({ "people": views }), StatusCode::OK)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PersonCreateBody {
    name: Option<String>,
    scopes: Option<Vec<String>>,
    quotas: Option<McpQuotas>,
}

fn validate_label(raw: Option<&str>) -> Result<String, ApiFailure> {
    let name = raw
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .ok_or_else(|| ApiFailure::invalid("name is required"))?;
    if name.len() > 40 {
        return Err(ApiFailure::invalid("name is too long"));
    }
    if name.chars().any(|c| c.is_control() || matches!(c, '<' | '>' | '"' | '\'' | '&')) {
        return Err(ApiFailure::invalid("name has forbidden characters"));
    }
    Ok(name.to_string())
}

fn validate_quotas(q: McpQuotas) -> Result<McpQuotas, ApiFailure> {
    if q.max_vms < 1 || q.max_vcpu < 1 || q.max_ram_mb < 1 || q.max_disk_gb < 1 || q.creates_per_day < 1 || q.gpu_memory_gb < 0 {
        return Err(ApiFailure::invalid("quotas must be positive"));
    }
    Ok(q)
}

async fn add_person(State(state): State<AppState>, request: Request) -> Result<Response, ApiFailure> {
    let caller = operator_write(&state, request.headers())?;
    limit(&state, "mcp-write", &remote_ip(&request), WRITES_PER_MINUTE, 60.0)?;
    let (parts, req_body) = request.into_parts();
    let bytes = read_body(&parts.headers, req_body).await?;
    let body: PersonCreateBody = serde_json::from_slice(&bytes).map_err(|_| ApiFailure::invalid("invalid JSON"))?;
    let name = validate_label(body.name.as_deref())?;
    let scopes = parse_scopes(body.scopes.as_deref())?.unwrap_or_else(McpScope::defaults);
    let quotas = validate_quotas(body.quotas.unwrap_or_else(McpQuotas::defaults))?;
    let id = McpService::new_id("mp-");
    let now = state.now();
    let person = match state.mcp.people.create(&id, &name, &scopes, quotas, now) {
        Ok(p) => p,
        Err(McpStoreError::NameTaken) => {
            return Err(ApiFailure::new(StatusCode::CONFLICT, "name_taken", "a person with that name already exists"));
        }
        Err(_) => return Err(ApiFailure::internal()),
    };
    let mut detail = HashMap::new();
    detail.insert("scopes".to_string(), join_scopes(&scopes));
    let _ = state.audit.record(&caller.name, "mcp.person_add", Some(&name), &detail, now);
    json_response(&json!({ "person": state.mcp.person_view(&person) }), StatusCode::CREATED)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PersonChangeBody {
    scopes: Option<Vec<String>>,
    quotas: Option<McpQuotas>,
}

async fn change_person(
    State(state): State<AppState>,
    Path(id): Path<String>,
    request: Request,
) -> Result<Response, ApiFailure> {
    let caller = operator_write(&state, request.headers())?;
    let (parts, req_body) = request.into_parts();
    let bytes = read_body(&parts.headers, req_body).await?;
    let body: PersonChangeBody = serde_json::from_slice(&bytes).map_err(|_| ApiFailure::invalid("invalid JSON"))?;
    if body.scopes.is_none() && body.quotas.is_none() {
        return Err(ApiFailure::invalid("nothing to change"));
    }
    let scopes = parse_scopes(body.scopes.as_deref())?;
    let quotas = body.quotas.map(validate_quotas).transpose()?;
    let person = state.mcp.people.get(&id).map_err(|_| ApiFailure::internal())?.ok_or_else(ApiFailure::not_found)?;
    state.mcp.people.change(&id, scopes.as_ref(), quotas).map_err(|_| ApiFailure::internal())?;
    let _ = state.audit.record(&caller.name, "mcp.person_change", Some(&person.name), &HashMap::new(), state.now());
    let updated = state.mcp.people.get(&id).map_err(|_| ApiFailure::internal())?.ok_or_else(ApiFailure::not_found)?;
    json_response(&json!({ "person": state.mcp.person_view(&updated) }), StatusCode::OK)
}

async fn disable_person(
    State(state): State<AppState>,
    Path(id): Path<String>,
    request: Request,
) -> Result<Response, ApiFailure> {
    set_person_disabled(state, id, request, true).await
}

async fn enable_person(
    State(state): State<AppState>,
    Path(id): Path<String>,
    request: Request,
) -> Result<Response, ApiFailure> {
    set_person_disabled(state, id, request, false).await
}

async fn set_person_disabled(
    state: AppState,
    id: String,
    request: Request,
    disabled: bool,
) -> Result<Response, ApiFailure> {
    let caller = operator_write(&state, request.headers())?;
    let person = state.mcp.people.get(&id).map_err(|_| ApiFailure::internal())?.ok_or_else(ApiFailure::not_found)?;
    let changed = state.mcp.people.set_disabled(&id, disabled, state.now()).map_err(|_| ApiFailure::internal())?;
    if changed {
        let action = if disabled { "mcp.person_disable" } else { "mcp.person_enable" };
        let _ = state.audit.record(&caller.name, action, Some(&person.name), &HashMap::new(), state.now());
    }
    let updated = state.mcp.people.get(&id).map_err(|_| ApiFailure::internal())?.ok_or_else(ApiFailure::not_found)?;
    json_response(&json!({ "person": state.mcp.person_view(&updated) }), StatusCode::OK)
}

async fn list_tokens(State(state): State<AppState>, request: Request) -> Result<Response, ApiFailure> {
    let _ = operator_read(&state, request.headers())?;
    let list = state.mcp.tokens.list().map_err(|_| ApiFailure::internal())?;
    let views: Vec<Value> = list.iter().map(|t| state.mcp.token_view(t)).collect();
    json_response(&json!({ "tokens": views }), StatusCode::OK)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TokenCreateBody {
    person_id: Option<String>,
    name: Option<String>,
    scopes: Option<Vec<String>>,
    expires_in_days: Option<i64>,
}

async fn create_token(State(state): State<AppState>, request: Request) -> Result<Response, ApiFailure> {
    let caller = operator_write(&state, request.headers())?;
    limit(&state, "mcp-write", &remote_ip(&request), WRITES_PER_MINUTE, 60.0)?;
    let (parts, req_body) = request.into_parts();
    let bytes = read_body(&parts.headers, req_body).await?;
    let body: TokenCreateBody = serde_json::from_slice(&bytes).map_err(|_| ApiFailure::invalid("invalid JSON"))?;
    let person_id = body.person_id.as_deref().filter(|s| !s.is_empty()).ok_or_else(|| ApiFailure::invalid("person_id is required"))?;
    let name = validate_label(body.name.as_deref())?;
    let days = body.expires_in_days.unwrap_or(DEFAULT_EXPIRY_DAYS);
    if !(1..=MAX_EXPIRY_DAYS).contains(&days) {
        return Err(ApiFailure::invalid("expires_in_days must be between 1 and 365"));
    }
    let person = state.mcp.people.get(person_id).map_err(|_| ApiFailure::internal())?.ok_or_else(ApiFailure::not_found)?;
    if person.is_disabled() {
        return Err(ApiFailure::new(StatusCode::CONFLICT, "person_disabled", "this person is disabled: enable them first"));
    }
    let scopes = parse_scopes(body.scopes.as_deref())?.unwrap_or_else(|| person.scopes.clone());
    if !scopes.is_subset(&person.scopes) {
        return Err(ApiFailure::invalid("token scopes must be among the person's scopes"));
    }
    let text = McpTokenRules::make();
    let now = state.now();
    let new_token = NewMcpToken {
        id: McpService::new_id("mt-"),
        name: name.to_string(),
        prefix: McpTokenRules::display_prefix(&text),
        person_id: person.id.clone(),
        token_hash: McpTokenRules::hash(&text),
        scopes: scopes.clone(),
        created_by: caller.name.clone(),
        created_at: now,
        expires_at: now + days * 86_400,
    };
    state.mcp.tokens.create(&new_token).map_err(|_| ApiFailure::internal())?;
    let stored = state.mcp.tokens.get(&new_token.id).map_err(|_| ApiFailure::internal())?.ok_or_else(ApiFailure::internal)?;
    let mut detail = HashMap::new();
    detail.insert("token".to_string(), new_token.name);
    detail.insert("prefix".to_string(), new_token.prefix);
    detail.insert("scopes".to_string(), join_scopes(&scopes));
    let _ = state.audit.record(&caller.name, "mcp.token_create", Some(&person.name), &detail, now);
    json_response(&json!({ "token": text, "info": state.mcp.token_view(&stored) }), StatusCode::CREATED)
}

async fn revoke_token(
    State(state): State<AppState>,
    Path(id): Path<String>,
    request: Request,
) -> Result<Response, ApiFailure> {
    let caller = operator_write(&state, request.headers())?;
    let token = state.mcp.tokens.get(&id).map_err(|_| ApiFailure::internal())?.ok_or_else(ApiFailure::not_found)?;
    let changed = state.mcp.tokens.revoke(&id, state.now()).map_err(|_| ApiFailure::internal())?;
    if changed {
        let mut detail = HashMap::new();
        detail.insert("prefix".to_string(), token.prefix);
        let _ = state.audit.record(&caller.name, "mcp.token_revoke", Some(&token.name), &detail, state.now());
    }
    let revoked = state.mcp.tokens.get(&id).map_err(|_| ApiFailure::internal())?.ok_or_else(ApiFailure::not_found)?;
    json_response(&json!({ "info": state.mcp.token_view(&revoked) }), StatusCode::OK)
}

#[derive(Deserialize)]
struct ActivityQuery {
    limit: Option<usize>,
}

async fn activity(
    State(state): State<AppState>,
    Query(query): Query<ActivityQuery>,
    request: Request,
) -> Result<Response, ApiFailure> {
    let _ = operator_read(&state, request.headers())?;
    let limit_n = query.limit.unwrap_or(DEFAULT_ACTIVITY_LIMIT);
    let rows = state.mcp.activity.recent(limit_n).map_err(|_| ApiFailure::internal())?;
    let views: Vec<Value> = rows.iter().map(|e| state.mcp.activity_view(e)).collect();
    json_response(&json!({ "activity": views }), StatusCode::OK)
}

fn parse_scopes(raw: Option<&[String]>) -> Result<Option<BTreeSet<McpScope>>, ApiFailure> {
    let Some(list) = raw else {
        return Ok(None);
    };
    if list.is_empty() {
        return Err(ApiFailure::invalid("scopes must not be empty"));
    }
    let mut set = BTreeSet::new();
    for item in list {
        let Some(scope) = McpScope::parse_one(item) else {
            return Err(ApiFailure::invalid(format!("unknown scope: {item}")));
        };
        set.insert(scope);
    }
    Ok(Some(set))
}

fn join_scopes(scopes: &BTreeSet<McpScope>) -> String {
    McpScope::ALL
        .iter()
        .filter(|s| scopes.contains(s))
        .map(|s| s.as_str())
        .collect::<Vec<_>>()
        .join(",")
}
