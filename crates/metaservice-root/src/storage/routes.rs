//! Storage map proxy routes (`Root/Storage/StorageRoutes.swift`, `StorageService.swift`).
//!
//! `GET /api/machines/{id}/storage` (60/min), `POST /api/machines/{id}/storage/scan` (6/min per machine -> 202).

use super::parse::{parse_storage_payload, StoragePayload, MAX_STORAGE_BYTES};
use crate::agent_client::AgentCall;
use crate::http::{json_response, limit, operator_read, operator_write, ApiFailure, RemoteIp};
use crate::monitor::shared_readings::iso_utc;
use crate::state::{AppState, Services};
use axum::extract::{Extension, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use axum::Router;
use serde::Serialize;
use std::time::Duration;

pub const STORAGE_READS_PER_MIN: usize = 60;
pub const STORAGE_SCANS_PER_MIN_PER_MACHINE: usize = 6;
const WINDOW_SECS: f64 = 60.0;
const STORAGE_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Serialize)]
pub struct StorageReply {
    pub state: &'static str,
    pub last_seen: Option<String>,
    pub fetched_at: Option<String>,
    pub storage: Option<StoragePayload>,
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/machines/:id/storage", get(get_storage))
        .route("/api/machines/:id/storage/scan", post(post_scan))
}

async fn proxy_storage(services: &Services, machine_id: &str, method: &str, path: &str) -> Result<StorageReply, ApiFailure> {
    let Ok(machine) = services.machines.get(machine_id, services.now()) else {
        return Err(ApiFailure::not_found());
    };
    let last_seen = machine.last_seen;
    if machine.state == "offline" {
        return Ok(StorageReply { state: "offline", last_seen, fetched_at: None, storage: None });
    }
    let call = AgentCall {
        timeout: Some(STORAGE_TIMEOUT),
        max_bytes: Some(MAX_STORAGE_BYTES),
        ..AgentCall::default()
    };
    let Ok(reply) = services.agent_client.call(machine_id, method, path, call).await else {
        return Ok(StorageReply { state: "offline", last_seen, fetched_at: None, storage: None });
    };
    if reply.status == 404 {
        return Ok(StorageReply { state: "old_helper", last_seen, fetched_at: None, storage: None });
    }
    if reply.status != 200 && reply.status != 202 {
        return Ok(StorageReply { state: "offline", last_seen, fetched_at: None, storage: None });
    }
    let Ok(payload) = parse_storage_payload(&reply.data) else {
        return Ok(StorageReply { state: "offline", last_seen, fetched_at: None, storage: None });
    };
    Ok(StorageReply {
        state: "online",
        last_seen,
        fetched_at: Some(iso_utc(services.now())),
        storage: Some(payload),
    })
}

async fn get_storage(
    State(state): State<AppState>,
    Extension(ip): Extension<RemoteIp>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, ApiFailure> {
    let _ = operator_read(&state, &headers)?;
    limit(&state, "machine-storage", &ip.0, STORAGE_READS_PER_MIN, WINDOW_SECS)?;
    let reply = proxy_storage(&state, &id, "GET", "/v1/storage").await?;
    json_response(&reply, StatusCode::OK)
}

async fn post_scan(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, ApiFailure> {
    let _ = operator_write(&state, &headers)?;
    limit(&state, "machine-storage-scan", &id, STORAGE_SCANS_PER_MIN_PER_MACHINE, WINDOW_SECS)?;
    let reply = proxy_storage(&state, &id, "POST", "/v1/storage/scan").await?;
    json_response(&reply, StatusCode::ACCEPTED)
}
