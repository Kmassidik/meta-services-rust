//! Expected refusals and the contract's JSON error shape (`Http/Failures.swift`).

use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use ms_core::strict_object::InputError;
use serde::Serialize;
use serde_json::json;

pub const JSON_TYPE: &str = "application/json";

#[derive(Debug, Clone)]
pub struct ApiFailure {
    pub status: StatusCode,
    pub code: String,
    pub message: String,
}

impl ApiFailure {
    pub fn new(status: StatusCode, code: &str, message: impl Into<String>) -> Self {
        Self { status, code: code.to_string(), message: message.into() }
    }
    pub fn unauthorized(message: &str) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "unauthorized", message)
    }
    pub fn sign_in_required() -> Self {
        Self::unauthorized("sign in required")
    }
    pub fn forbidden(message: &str) -> Self {
        Self::new(StatusCode::FORBIDDEN, "forbidden", message)
    }
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "invalid_input", message)
    }
    pub fn not_found() -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", "no such thing")
    }
    pub fn too_many() -> Self {
        Self::new(StatusCode::TOO_MANY_REQUESTS, "rate_limited", "too many requests, try again shortly")
    }
    pub fn too_large() -> Self {
        Self::new(StatusCode::PAYLOAD_TOO_LARGE, "too_large", "request refused")
    }
    pub fn internal() -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", "internal error")
    }
    pub fn conflict(code: &str, message: &str) -> Self {
        Self::new(StatusCode::CONFLICT, code, message)
    }
}

impl From<InputError> for ApiFailure {
    fn from(error: InputError) -> Self {
        Self::invalid(error.0)
    }
}

impl From<root_core::InputError> for ApiFailure {
    fn from(error: root_core::InputError) -> Self {
        Self::invalid(error.message)
    }
}

impl From<root_store::DatabaseError> for ApiFailure {
    fn from(error: root_store::DatabaseError) -> Self {
        eprintln!("unexpected database error: {error}");
        Self::internal()
    }
}

/// The contract's error body, `{"error":{"code","message"}}`.
pub fn error_body(code: &str, message: &str) -> Vec<u8> {
    json!({"error": {"code": code, "message": message}}).to_string().into_bytes()
}

pub fn json_response<T: Serialize>(value: &T, status: StatusCode) -> Result<Response, ApiFailure> {
    let bytes = serde_json::to_vec(value).map_err(|_| ApiFailure::internal())?;
    let mut response = Response::new(axum::body::Body::from(bytes));
    *response.status_mut() = status;
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(JSON_TYPE));
    Ok(response)
}

impl IntoResponse for ApiFailure {
    fn into_response(self) -> Response {
        let mut response = Response::new(axum::body::Body::from(error_body(&self.code, &self.message)));
        *response.status_mut() = self.status;
        response
            .headers_mut()
            .insert(header::CONTENT_TYPE, HeaderValue::from_static(JSON_TYPE));
        response
    }
}
