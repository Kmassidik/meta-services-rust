//! Sandbox public API auth (API key + Cookie rejection), flat error shape, and PortHosts / PortToken crypto.

use crate::http::{remote_ip, JSON_TYPE};
use crate::state::AppState;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::Response;
use ms_core::SecretBox;
use root_store::sandboxes_store::{ApiKeyAuthError, StoredApiKey};
use serde_json::json;
use subtle::ConstantTimeEq;

pub const API_KEY_HEADER: &str = "x-api-key";
pub const PORT_TOKEN_HEADER: &str = "x-port-token";
pub const PORT_TOKEN_QUERY: &str = "token";
pub const ACCESS_TOKEN_PURPOSE: &str = "sandbox-access-token";
pub const PORT_LABEL_PURPOSE: &str = "sandbox-port-label";
pub const PORT_TOKEN_PURPOSE: &str = "sandbox-port-token";
pub const PORT_TOKEN_VERSION: &str = "v1";
pub const PORT_TOKEN_LIFETIME_SECS: i64 = 15 * 60;
pub const PORT_TOKEN_MAC_CHARS: usize = 32;
pub const PORT_TOKEN_MAX_LEN: usize = 200;
pub const PORT_LABEL_CHARS: usize = 16;
pub const BAD_KEY_LIMIT: usize = 10;
pub const BAD_KEY_WINDOW_SECS: f64 = 60.0;
pub const CREATES_PER_MINUTE: usize = 30;
pub const CHANGES_PER_MINUTE: usize = 120;

const BASE32_ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
const LABEL_HEX_CHARS: usize = 20; // 20 hex chars = 80 bits = 16 base32 chars

#[derive(Debug, Clone)]
pub struct SandboxApiError {
    pub status: StatusCode,
    pub message: String,
    pub error_code: &'static str,
}

impl SandboxApiError {
    pub fn new(status: StatusCode, error_code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
            error_code,
        }
    }

    pub fn session_cookie() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            "session_cookie",
            "Session cookies are not accepted on the sandbox API; send an API key.",
        )
    }

    pub fn missing_key() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            "invalid_key",
            "The API key is missing or not one of ours.",
        )
    }

    pub fn revoked_key() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            "revoked_key",
            "This API key was revoked.",
        )
    }

    pub fn too_many() -> Self {
        Self::new(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            "Too many requests; slow down and try again.",
        )
    }

    pub fn not_found() -> Self {
        Self::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "No such sandbox.",
        )
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "invalid_input", message)
    }

    pub fn into_response(self) -> Response {
        let body = json!({
            "code": self.status.as_u16(),
            "message": self.message,
            "error_code": self.error_code,
        });
        let bytes = serde_json::to_vec(&body).unwrap_or_else(|_| b"{}".to_vec());
        let mut resp = Response::new(Body::from(bytes));
        *resp.status_mut() = self.status;
        resp.headers_mut()
            .insert(header::CONTENT_TYPE, HeaderValue::from_static(JSON_TYPE));
        resp
    }
}

/// Authenticates a public E2B API request:
/// 1. Rejects any `Cookie` header with `401 session_cookie`.
/// 2. Checks per-IP bad-key lockout (10/60s -> `429`).
/// 3. Extracts `X-API-Key` or `Authorization: Bearer msb_<8>_<43>`.
/// 4. Verifies against `ApiKeyStore` (hashes only the 43-char secret suffix).
pub fn authenticate_api_key(
    state: &AppState,
    request: &Request,
) -> Result<StoredApiKey, SandboxApiError> {
    if request.headers().contains_key(header::COOKIE) {
        return Err(SandboxApiError::session_cookie());
    }
    let ip = remote_ip(request);
    let bad_key = format!("sandboxbadkey:{ip}");
    if state.throttle.is_full(&bad_key, BAD_KEY_LIMIT) {
        return Err(SandboxApiError::too_many());
    }
    let presented = extract_api_key(request.headers())?;
    match state.sandboxes.api_keys.authenticate(&presented, state.now()) {
        Ok(key) => Ok(key),
        Err(ApiKeyAuthError::Refused(refusal)) => {
            let _ = state.throttle.allow(&bad_key, BAD_KEY_LIMIT, BAD_KEY_WINDOW_SECS);
            if refusal.is_revoked() {
                return Err(SandboxApiError::revoked_key());
            }
            Err(SandboxApiError::missing_key())
        }
        Err(ApiKeyAuthError::Sqlite(_)) => Err(SandboxApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "Something went wrong on our side.",
        )),
    }
}

fn extract_api_key(headers: &HeaderMap) -> Result<String, SandboxApiError> {
    let from_header = headers
        .get(API_KEY_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let from_auth = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match (from_header, from_auth) {
        (Some(a), Some(b)) if a == b => Ok(a.to_string()),
        (Some(_), Some(_)) => Err(SandboxApiError::missing_key()),
        (Some(a), None) => Ok(a.to_string()),
        (None, Some(b)) => Ok(b.to_string()),
        (None, None) => Err(SandboxApiError::missing_key()),
    }
}

/// Derives `envdAccessToken` via `SecretBox::signature(id, "sandbox-access-token")`.
pub fn envd_access_token(secret_box: &SecretBox, sandbox_id: &str) -> String {
    secret_box.signature(sandbox_id, ACCESS_TOKEN_PURPOSE)
}

/// Derives the 16-char lowercase RFC 4648 base32 port label from `SecretBox::signature("<id>:<port>", "sandbox-port-label")`.
pub fn port_label(secret_box: &SecretBox, sandbox_id: &str, port: i64) -> String {
    let subject = format!("{sandbox_id}:{port}");
    let sig = secret_box.signature(&subject, PORT_LABEL_PURPOSE);
    label_from_signature(&sig).unwrap_or_default()
}

/// Encodes the first 80 bits (20 hex chars) of a lowercase hex signature into 16 lowercase base32 chars.
pub fn label_from_signature(signature: &str) -> Option<String> {
    if signature.len() < LABEL_HEX_CHARS {
        return None;
    }
    let mut bits = Vec::with_capacity(80);
    for ch in signature.bytes().take(LABEL_HEX_CHARS) {
        let nibble = hex_nibble(ch)?;
        bits.push((nibble >> 3) & 1);
        bits.push((nibble >> 2) & 1);
        bits.push((nibble >> 1) & 1);
        bits.push(nibble & 1);
    }
    let mut out = String::with_capacity(PORT_LABEL_CHARS);
    for chunk in bits.chunks_exact(5) {
        let idx = ((chunk[0] as usize) << 4)
            | ((chunk[1] as usize) << 3)
            | ((chunk[2] as usize) << 2)
            | ((chunk[3] as usize) << 1)
            | (chunk[4] as usize);
        out.push(BASE32_ALPHABET[idx] as char);
    }
    Some(out)
}

pub fn is_valid_port_label(text: &str) -> bool {
    text.len() == PORT_LABEL_CHARS && text.bytes().all(|b| BASE32_ALPHABET.contains(&b))
}

/// Extracts `<16-char-base32>` from `Host: <label>.<domain>[:port]`.
pub fn extract_label_from_host(host: Option<&str>, domain: &str) -> Option<String> {
    let raw = host?;
    let name = raw.split(':').next()?.to_ascii_lowercase();
    let suffix = format!(".{}", domain.to_ascii_lowercase());
    if name.len() != PORT_LABEL_CHARS + suffix.len() || !name.ends_with(&suffix) {
        return None;
    }
    let label = &name[..PORT_LABEL_CHARS];
    if !is_valid_port_label(label) {
        return None;
    }
    Some(label.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortTokenClaims {
    pub label: String,
    pub sandbox: String,
    pub port: i64,
    pub expires_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortTokenRefusal {
    Expired,
    WrongLabel,
    Malformed,
}

pub fn port_token_subject(label: &str, sandbox: &str, port: i64, expires_at: i64) -> String {
    format!("{PORT_TOKEN_VERSION}:{label}:{sandbox}:{port}:{expires_at}")
}

/// Issues a 15-minute `PortToken`: `v1.<label>.<expiry>.<sandbox>.<port>.<32-hex-mac>`.
pub fn issue_port_token(
    secret_box: &SecretBox,
    label: &str,
    sandbox: &str,
    port: i64,
    now_secs: i64,
) -> (String, i64) {
    let expires_at = now_secs + PORT_TOKEN_LIFETIME_SECS;
    let subject = port_token_subject(label, sandbox, port, expires_at);
    let sig = secret_box.signature(&subject, PORT_TOKEN_PURPOSE);
    let mac: String = sig.chars().take(PORT_TOKEN_MAC_CHARS).collect();
    let token = format!("{PORT_TOKEN_VERSION}.{label}.{expires_at}.{sandbox}.{port}.{mac}");
    (token, expires_at)
}

pub fn verify_port_token(
    secret_box: &SecretBox,
    token: &str,
    expected_label: &str,
    now_secs: i64,
) -> Result<PortTokenClaims, PortTokenRefusal> {
    if token.len() > PORT_TOKEN_MAX_LEN {
        return Err(PortTokenRefusal::Malformed);
    }
    let parts: Vec<&str> = token.split('.').collect();
    if parts.len() != 6 || parts[0] != PORT_TOKEN_VERSION {
        return Err(PortTokenRefusal::Malformed);
    }
    let label = parts[1];
    let Ok(expires_at) = parts[2].parse::<i64>() else {
        return Err(PortTokenRefusal::Malformed);
    };
    let sandbox = parts[3];
    let Ok(port) = parts[4].parse::<i64>() else {
        return Err(PortTokenRefusal::Malformed);
    };
    let mac = parts[5];
    if !is_valid_port_label(label) || sandbox.is_empty() || !(1..=65_535).contains(&port) || mac.len() != PORT_TOKEN_MAC_CHARS {
        return Err(PortTokenRefusal::Malformed);
    }
    if label != expected_label {
        return Err(PortTokenRefusal::WrongLabel);
    }
    if expires_at <= now_secs {
        return Err(PortTokenRefusal::Expired);
    }
    let subject = port_token_subject(label, sandbox, port, expires_at);
    let sig = secret_box.signature(&subject, PORT_TOKEN_PURPOSE);
    let expected_mac = &sig[..PORT_TOKEN_MAC_CHARS];
    if !bool::from(expected_mac.as_bytes().ct_eq(mac.as_bytes())) {
        return Err(PortTokenRefusal::Malformed);
    }
    Ok(PortTokenClaims {
        label: label.to_string(),
        sandbox: sandbox.to_string(),
        port,
        expires_at,
    })
}

/// Extracts `?token=` or `X-Port-Token`. If both are present they must agree.
pub fn presented_port_token(query: Option<&str>, header_val: Option<&str>) -> Option<String> {
    let from_query = query.and_then(|q| {
        q.split('&')
            .filter_map(|pair| pair.split_once('='))
            .find(|(k, _)| *k == PORT_TOKEN_QUERY)
            .map(|(_, v)| v)
            .filter(|v| !v.is_empty())
    });
    let from_header = header_val.filter(|v| !v.is_empty());
    match (from_query, from_header) {
        (Some(a), Some(b)) if bool::from(a.as_bytes().ct_eq(b.as_bytes())) => Some(a.to_string()),
        (Some(_), Some(_)) => None,
        (Some(a), None) => Some(a.to_string()),
        (None, Some(b)) => Some(b.to_string()),
        (None, None) => None,
    }
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    }
}
