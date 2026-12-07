//! Middleware, outermost first: security headers, client address, error mapping.

use super::failure::{error_body, ApiFailure, JSON_TYPE};
use crate::state::AppState;
use axum::body::Body;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{header, HeaderName, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use root_core::ClientAddress;
use std::net::SocketAddr;

pub const API_POLICY: &str = "default-src 'none'; frame-ancestors 'none'";
pub const HSTS_VALUE: &str = "max-age=31536000";
pub const UNKNOWN_PEER: &str = "unknown";
pub const MAX_BODY_BYTES: usize = 64 * 1024;
pub const MAX_HEADER_BYTES: usize = 64 * 1024;
const CSP: &str = "content-security-policy";
const HSTS: &str = "strict-transport-security";
const CONTRACT: &str = "x-metaservice-contract";

/// The caller's address as the guards see it.
#[derive(Debug, Clone)]
pub struct RemoteIp(pub String);

pub async fn security_headers(State(state): State<AppState>, request: Request, next: Next) -> Response {
    apply_security_headers(request, next, state.config.cookies_are_secure()).await
}

pub async fn security_headers_no_hsts(request: Request, next: Next) -> Response {
    apply_security_headers(request, next, false).await
}

async fn apply_security_headers(request: Request, next: Next, include_hsts: bool) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    if !headers.contains_key(header::CACHE_CONTROL) {
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    if include_hsts {
        headers.insert(HeaderName::from_static(HSTS), HeaderValue::from_static(HSTS_VALUE));
    }
    let csp = HeaderName::from_static(CSP);
    if !headers.contains_key(&csp) {
        headers.insert(csp, HeaderValue::from_static(API_POLICY));
    }
    headers.insert(
        HeaderName::from_static(CONTRACT),
        HeaderValue::from_static(ms_core::CONTRACT_VERSION),
    );
    response
}

/// Trusts `CF-Connecting-IP` only when the peer is this machine and the panel is public https.
pub async fn client_address(State(state): State<AppState>, mut request: Request, next: Next) -> Response {
    let peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map_or_else(|| UNKNOWN_PEER.to_string(), |info| info.0.ip().to_string());
    let forwarded = request
        .headers()
        .get(ClientAddress::HEADER)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    let trust = state.config.cookies_are_secure();
    let resolved = ClientAddress::resolve(&peer, forwarded.as_deref(), trust);
    request.extensions_mut().insert(RemoteIp(resolved));
    next.run(request).await
}

fn code_for(status: StatusCode) -> &'static str {
    match status {
        StatusCode::PAYLOAD_TOO_LARGE => "too_large",
        StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED => "not_found",
        StatusCode::BAD_REQUEST => "invalid_input",
        s if s.is_server_error() => "internal",
        _ => "refused",
    }
}

fn is_json(response: &Response) -> bool {
    response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|text| text.starts_with(JSON_TYPE))
}

/// Anything refused outside our own handlers (405, framework rejections) leaves in the contract's error shape.
pub async fn error_mapping(request: Request, next: Next) -> Response {
    let response = next.run(request).await;
    let status = response.status();
    let mapped_status = if status == StatusCode::METHOD_NOT_ALLOWED { StatusCode::NOT_FOUND } else { status };
    let needs_mapping = (status.is_client_error() || status.is_server_error()) && !is_json(&response);
    if !needs_mapping {
        return response;
    }
    let message = match mapped_status {
        StatusCode::NOT_FOUND => "no such thing",
        s if s.is_server_error() => "internal error",
        _ => "request refused",
    };
    let mut mapped = Response::new(Body::from(error_body(code_for(status), message)));
    *mapped.status_mut() = mapped_status;
    mapped.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static(JSON_TYPE));
    mapped
}

/// Refuses requests with huge headers (> 64 KiB) or declared Content-Length > 64 KiB before route dispatch.
pub async fn request_limits(request: Request, next: Next) -> Response {
    let declared = request
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok());
    if declared.is_some_and(|len| len > MAX_BODY_BYTES as u64) {
        return ApiFailure::too_large().into_response();
    }
    let header_bytes: usize = request
        .headers()
        .iter()
        .map(|(k, v)| k.as_str().len() + v.as_bytes().len() + 4)
        .sum();
    if header_bytes > MAX_HEADER_BYTES {
        return ApiFailure::new(
            StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE,
            "too_large",
            "request headers too large",
        )
        .into_response();
    }
    next.run(request).await
}
