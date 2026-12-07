//! HTTP plumbing: JSON failures, layers (headers, client address, error mapping) and guards.

pub mod failure;
pub mod guards;
pub mod layers;

pub use failure::{json_response, ApiFailure, JSON_TYPE};
pub use guards::{
    bearer_or_refuse, limit, operator_read, operator_write, read_body, refuse_bad_token, remote_ip,
    OperatorCaller, CSRF_HEADER,
};
pub use layers::{RemoteIp, MAX_BODY_BYTES};

use crate::state::AppState;
use axum::routing::get;
use axum::Router;
use axum::middleware::from_fn_with_state;
use axum::response::Response;

/// Wraps a router in the core layers. Outermost to innermost: security headers, client address, error mapping, limits.
pub fn with_core_layers(router: Router<AppState>, state: AppState) -> Router {
    with_core_layers_stateless(router.with_state(state.clone()), state)
}

/// Same core layers for a router that already has its own state(s) attached.
pub fn with_core_layers_stateless(router: Router, state: AppState) -> Router {
    router
        .layer(axum::extract::DefaultBodyLimit::max(layers::MAX_BODY_BYTES))
        .layer(axum::middleware::from_fn(layers::request_limits))
        .layer(axum::middleware::from_fn(layers::error_mapping))
        .layer(from_fn_with_state(state.clone(), layers::client_address))
        .layer(from_fn_with_state(state, layers::security_headers))
}

/// Core layers for the agent listener (:9102), which never sends HSTS.
pub fn with_agent_layers_stateless(router: Router, state: AppState) -> Router {
    router
        .layer(axum::extract::DefaultBodyLimit::max(layers::MAX_BODY_BYTES))
        .layer(axum::middleware::from_fn(layers::request_limits))
        .layer(axum::middleware::from_fn(layers::error_mapping))
        .layer(from_fn_with_state(state, layers::client_address))
        .layer(axum::middleware::from_fn(layers::security_headers_no_hsts))
}

/// `GET /health`, answered on both listeners.
pub fn health_router() -> Router<AppState> {
    Router::new().route("/health", get(health))
}

async fn health() -> Result<Response, ApiFailure> {
    json_response(&serde_json::json!({"status": "ok"}), axum::http::StatusCode::OK)
}
