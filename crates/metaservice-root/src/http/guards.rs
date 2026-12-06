//! The checks in front of routes: host, session, origin, CSRF, bearer tokens, body size, throttles (`Http/Guards.swift`).

use super::failure::ApiFailure;
use super::layers::{RemoteIp, MAX_BODY_BYTES};
use crate::state::{AppState, Services};
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap};
use axum::middleware::Next;
use axum::response::Response;
use ms_core::Tokens;
use root_core::{Cookies, Origin, OperatorGate};

pub const BAD_TOKEN_LIMIT: usize = 10;
pub const BAD_TOKEN_WINDOW_SECS: f64 = 60.0;
pub const CSRF_HEADER: &str = "x-csrf-token";
pub const MAX_BEARER_HEADER: usize = 600;
const BEARER_PREFIX: &str = "Bearer ";

#[derive(Debug, Clone)]
pub struct OperatorCaller {
    pub name: String,
    pub csrf_token: String,
}

fn text<'a>(headers: &'a HeaderMap, name: impl header::AsHeaderName) -> Option<&'a str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

pub fn require_host(services: &Services, headers: &HeaderMap) -> Result<(), ApiFailure> {
    let host = text(headers, header::HOST);
    if OperatorGate::host_matches(host, &services.config.public_base_url) {
        return Ok(());
    }
    Err(ApiFailure::forbidden("request host not allowed"))
}

pub fn require_origin(services: &Services, headers: &HeaderMap) -> Result<(), ApiFailure> {
    let origin = text(headers, header::ORIGIN);
    if Origin::matches(origin, &services.config.public_base_url) {
        return Ok(());
    }
    Err(ApiFailure::forbidden("request origin not allowed"))
}

/// Anything the panel reads: the right Host plus a valid session.
pub fn operator_read(services: &Services, headers: &HeaderMap) -> Result<OperatorCaller, ApiFailure> {
    require_host(services, headers)?;
    let name = services.config.session_cookie_name();
    let cookie = Cookies::value(name, text(headers, header::COOKIE));
    let Some(token) = cookie else { return Err(ApiFailure::sign_in_required()) };
    let session = services.sessions.lookup(&token, services.now())?;
    let Some(session) = session else { return Err(ApiFailure::sign_in_required()) };
    Ok(OperatorCaller { name: session.username, csrf_token: session.csrf_token })
}

/// Anything that changes state: also the exact Origin and this session's CSRF header.
pub fn operator_write(services: &Services, headers: &HeaderMap) -> Result<OperatorCaller, ApiFailure> {
    let caller = operator_read(services, headers)?;
    require_origin(services, headers)?;
    let sent = text(headers, CSRF_HEADER);
    match sent {
        Some(sent) if Tokens::constant_time_eq(sent, &caller.csrf_token) => Ok(caller),
        _ => Err(ApiFailure::forbidden("missing or wrong CSRF token")),
    }
}

pub fn bad_token_key(ip: &str) -> String {
    format!("badtoken:{ip}")
}

pub fn bearer(headers: &HeaderMap) -> Option<String> {
    let header = text(headers, header::AUTHORIZATION)?;
    if header.chars().count() > MAX_BEARER_HEADER {
        return None;
    }
    let token = header.strip_prefix(BEARER_PREFIX)?;
    (!token.is_empty()).then(|| token.to_string())
}

fn count_bad_token(services: &Services, ip: &str) {
    let key = bad_token_key(ip);
    services.throttle.allow(&key, BAD_TOKEN_LIMIT, BAD_TOKEN_WINDOW_SECS);
}

/// The Bearer token, after checking the address is not locked out for sending too many bad ones.
pub fn bearer_or_refuse(services: &Services, headers: &HeaderMap, ip: &str) -> Result<String, ApiFailure> {
    if services.throttle.is_full(&bad_token_key(ip), BAD_TOKEN_LIMIT) {
        return Err(ApiFailure::too_many());
    }
    let Some(token) = bearer(headers) else {
        count_bad_token(services, ip);
        return Err(ApiFailure::unauthorized("missing or wrong token"));
    };
    Ok(token)
}

/// Counts a wrong token against the address (call when a token lookup fails).
pub fn refuse_bad_token(services: &Services, ip: &str) -> ApiFailure {
    count_bad_token(services, ip);
    ApiFailure::unauthorized("missing or wrong token")
}

/// Reads at most 64 KiB; a larger declared or actual body is `too_large`.
pub async fn read_body(headers: &HeaderMap, body: Body) -> Result<Vec<u8>, ApiFailure> {
    let declared = text(headers, header::CONTENT_LENGTH).and_then(|v| v.parse::<usize>().ok());
    if declared.is_some_and(|size| size > MAX_BODY_BYTES) {
        return Err(ApiFailure::too_large());
    }
    let bytes = axum::body::to_bytes(body, MAX_BODY_BYTES).await.map_err(|_| ApiFailure::too_large())?;
    Ok(bytes.to_vec())
}

pub fn limit(services: &Services, name: &str, ip: &str, max: usize, seconds: f64) -> Result<(), ApiFailure> {
    if services.throttle.allow(&format!("{name}:{ip}"), max, seconds) {
        return Ok(());
    }
    Err(ApiFailure::too_many())
}

pub fn remote_ip(request: &Request) -> String {
    let found = request.extensions().get::<RemoteIp>();
    found.map_or_else(|| super::layers::UNKNOWN_PEER.to_string(), |ip| ip.0.clone())
}

/// Layer for the lead: refuses without a session, and stores the `OperatorCaller` in the request.
pub async fn require_operator_read(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Result<Response, ApiFailure> {
    let caller = operator_read(&state, request.headers())?;
    request.extensions_mut().insert(crate::machines::operator_routes::Operator(caller.name.clone()));
    request.extensions_mut().insert(caller);
    Ok(next.run(request).await)
}

/// Layer for the lead: session + Origin + CSRF.
pub async fn require_operator_write(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Result<Response, ApiFailure> {
    let caller = operator_write(&state, request.headers())?;
    request.extensions_mut().insert(crate::machines::operator_routes::Operator(caller.name.clone()));
    request.extensions_mut().insert(caller);
    Ok(next.run(request).await)
}
