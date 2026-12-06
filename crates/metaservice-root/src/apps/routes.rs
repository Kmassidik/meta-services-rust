//! Operator routes for per-VM app state and retry (`Apps/AppRoutes.swift`).

use crate::http::{json_response, limit, operator_read, operator_write, remote_ip, ApiFailure};
use crate::state::AppState;
use axum::extract::{Path, Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use axum::Router;
use root_core::Ids;

pub const READS_PER_MINUTE: usize = 120;
pub const CHANGES_PER_MINUTE: usize = 30;
const WINDOW_SECS: f64 = 60.0;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/machines/:id/workloads/:workload/app", get(show))
        .route("/api/machines/:id/workloads/:workload/app/retry", post(retry))
}

async fn show(
    State(state): State<AppState>,
    Path((machine, workload)): Path<(String, String)>,
    request: Request,
) -> Result<Response, ApiFailure> {
    let _caller = operator_read(&state, request.headers())?;
    let ip = remote_ip(&request);
    limit(&state, "app-read", &ip, READS_PER_MINUTE, WINDOW_SECS)?;
    if !Ids::is_valid(&machine) || !Ids::is_valid(&workload) {
        return Err(ApiFailure::not_found());
    }
    let view = state.apps.view(&machine, &workload)?;
    json_response(&view, StatusCode::OK)
}

async fn retry(
    State(state): State<AppState>,
    Path((machine, workload)): Path<(String, String)>,
    request: Request,
) -> Result<Response, ApiFailure> {
    let caller = operator_write(&state, request.headers())?;
    let ip = remote_ip(&request);
    limit(&state, "app-change", &ip, CHANGES_PER_MINUTE, WINDOW_SECS)?;
    if !Ids::is_valid(&machine) || !Ids::is_valid(&workload) {
        return Err(ApiFailure::not_found());
    }
    let view = state.apps.retry(&caller.name, &machine, &workload)?;
    json_response(&view, StatusCode::OK)
}
