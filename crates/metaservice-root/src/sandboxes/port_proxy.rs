//! Outermost Host-based port proxy middleware (`SandboxPortRoutes`) on `:9100`.
//!
//! Intercepts `Host: <16-char-base32>.<SANDBOX_DOMAIN>` BEFORE `/health`, `/api/*`, and UI,
//! validates `?token=` or `X-Port-Token`, and forwards up to 16 MiB to the helper's
//! `/v1/sandboxes/:id/ports/:port/:path` with `X-MetaService-Token`.

use crate::sandboxes::auth::{
    extract_label_from_host, presented_port_token, verify_port_token, PortTokenRefusal,
    SandboxApiError, PORT_TOKEN_HEADER,
};
use crate::state::AppState;
use axum::body::{to_bytes, Body};
use axum::extract::{Request, State};
use axum::http::{header, HeaderName, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::Response;
use root_store::sandboxes_store::SandboxState;
use std::time::Duration;

pub const MAX_PROXY_BODY_BYTES: usize = 16 * 1024 * 1024;
const FORWARD_TIMEOUT: Duration = Duration::from_secs(30);
const HELPER_TOKEN_HEADER: &str = "X-MetaService-Token";

pub async fn sandbox_port_middleware(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    let host = request
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .or_else(|| request.uri().authority().map(|a| a.as_str()));
    let Some(label) = extract_label_from_host(host, &state.config.sandbox_domain) else {
        return next.run(request).await;
    };
    match handle_port_request(&state, &label, request).await {
        Ok(resp) => resp,
        Err(err) => err.into_response(),
    }
}

async fn handle_port_request(
    state: &AppState,
    label: &str,
    request: Request,
) -> Result<Response, SandboxApiError> {
    let port_rec = state
        .sandboxes
        .ports
        .find_by_label(label)
        .map_err(|_| port_unreachable())?
        .ok_or_else(port_not_found)?;
    let token_header = request
        .headers()
        .get(PORT_TOKEN_HEADER)
        .and_then(|v| v.to_str().ok());
    let token = presented_port_token(request.uri().query(), token_header)
        .ok_or_else(|| SandboxApiError::new(StatusCode::UNAUTHORIZED, "invalid_port_token", "Port token is required."))?;
    let claims = verify_port_token(&state.secret_box, &token, label, state.now()).map_err(map_token_refusal)?;
    if port_rec.sandbox != claims.sandbox || port_rec.port != claims.port {
        return Err(port_not_found());
    }
    let sbx = state
        .sandboxes
        .sandboxes
        .get(&port_rec.sandbox)
        .map_err(|_| port_unreachable())?
        .ok_or_else(port_not_found)?;
    if sbx.state != SandboxState::Running {
        return Err(port_unreachable());
    }
    forward_to_helper(state, &sbx.machine, &port_rec.sandbox, port_rec.port, request).await
}

fn strip_port_token_query(query: Option<&str>) -> Option<String> {
    let raw = query?;
    let kept: Vec<&str> = raw
        .split('&')
        .filter(|pair| !pair.is_empty())
        .filter(|pair| pair.split_once('=').map_or(*pair, |(k, _)| k) != crate::sandboxes::auth::PORT_TOKEN_QUERY)
        .collect();
    if kept.is_empty() {
        return None;
    }
    Some(kept.join("&"))
}

fn should_skip_request_header(name: &str) -> bool {
    matches!(
        name,
        "host"
            | "connection"
            | "keep-alive"
            | "proxy-authenticate"
            | "proxy-authorization"
            | "te"
            | "trailers"
            | "transfer-encoding"
            | "upgrade"
            | "content-length"
            | "cookie"
            | "x-port-token"
            | "x-metaservice-token"
    )
}

async fn forward_to_helper(
    state: &AppState,
    machine: &str,
    sandbox_id: &str,
    port: i64,
    request: Request,
) -> Result<Response, SandboxApiError> {
    let method = request.method().clone();
    let req_headers = request.headers().clone();
    let req_path = request.uri().path().trim_start_matches('/');
    let mut helper_path = format!("/v1/sandboxes/{sandbox_id}/ports/{port}/{req_path}");
    if let Some(q) = strip_port_token_query(request.uri().query()) {
        helper_path.push('?');
        helper_path.push_str(&q);
    }
    let (target_url, helper_token) = state
        .agent_client
        .target(machine, "http", &helper_path)
        .map_err(|_| port_unreachable())?;
    let body_bytes = to_bytes(request.into_body(), MAX_PROXY_BODY_BYTES)
        .await
        .map_err(|_| SandboxApiError::new(StatusCode::PAYLOAD_TOO_LARGE, "too_large", "Body exceeds 16 MiB limit."))?;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .timeout(FORWARD_TIMEOUT)
        .build()
        .map_err(|_| port_unreachable())?;
    let req_method = reqwest::Method::from_bytes(method.as_str().as_bytes())
        .unwrap_or(reqwest::Method::GET);
    let mut builder = client
        .request(req_method, target_url)
        .header(HELPER_TOKEN_HEADER, helper_token);
    for (name, value) in &req_headers {
        let lower = name.as_str().to_ascii_lowercase();
        if should_skip_request_header(&lower) {
            continue;
        }
        if let Ok(val) = value.to_str() {
            builder = builder.header(name.as_str(), val);
        }
    }
    let upstream = builder
        .body(body_bytes.to_vec())
        .send()
        .await
        .map_err(|_| port_unreachable())?;
    copy_upstream_response(upstream).await
}

async fn copy_upstream_response(upstream: reqwest::Response) -> Result<Response, SandboxApiError> {
    let status = StatusCode::from_u16(upstream.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let headers = upstream.headers().clone();
    let bytes = upstream.bytes().await.map_err(|_| port_unreachable())?;
    let mut resp = Response::new(Body::from(bytes));
    *resp.status_mut() = status;
    for (name, value) in &headers {
        if let (Ok(hn), Ok(hv)) = (
            HeaderName::from_bytes(name.as_str().as_bytes()),
            HeaderValue::from_bytes(value.as_bytes()),
        ) {
            resp.headers_mut().append(hn, hv);
        }
    }
    Ok(resp)
}

fn map_token_refusal(refusal: PortTokenRefusal) -> SandboxApiError {
    match refusal {
        PortTokenRefusal::Expired => {
            SandboxApiError::new(StatusCode::UNAUTHORIZED, "invalid_port_token", "Port token has expired.")
        }
        PortTokenRefusal::WrongLabel => {
            SandboxApiError::new(StatusCode::UNAUTHORIZED, "invalid_port_token", "Port token does not match this host.")
        }
        PortTokenRefusal::Malformed => {
            SandboxApiError::new(StatusCode::UNAUTHORIZED, "invalid_port_token", "Port token is invalid.")
        }
    }
}

fn port_not_found() -> SandboxApiError {
    SandboxApiError::new(
        StatusCode::BAD_GATEWAY,
        "port_not_found",
        "The sandbox port is not found.",
    )
}

fn port_unreachable() -> SandboxApiError {
    SandboxApiError::new(
        StatusCode::BAD_GATEWAY,
        "port_unreachable",
        "The sandbox port is not reachable.",
    )
}
