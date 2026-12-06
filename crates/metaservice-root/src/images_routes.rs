//! Image catalog and per-machine image readiness (`Images/ImagesRoutes.swift` + `ImagesService.swift`).

use crate::agent_client::AgentCall;
use crate::http::{json_response, limit, operator_read, remote_ip, ApiFailure};
use crate::state::AppState;
use axum::extract::{Path, Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use root_core::{HelperImage, HelperImagesAnswer, Ids, ImageCatalog, ImageEntry, MachineImagesReply};
use root_store::MachineError;
use serde::Serialize;
use std::time::Duration;

pub const READS_PER_MINUTE: usize = 120;
pub const HELPER_TIMEOUT_SECONDS: u64 = 10;
const WINDOW_SECS: f64 = 60.0;
const MISSING_ROUTE_STATUS: u16 = 404;
const OFFLINE_STATE: &str = "offline";

#[derive(Serialize)]
struct CatalogReply {
    images: Vec<ImageEntry>,
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/images", get(catalog))
        .route("/api/machines/:id/images", get(for_machine))
}

async fn catalog(State(state): State<AppState>, request: Request) -> Result<Response, ApiFailure> {
    let _caller = operator_read(&state, request.headers())?;
    let ip = remote_ip(&request);
    limit(&state, "images", &ip, READS_PER_MINUTE, WINDOW_SECS)?;
    json_response(&CatalogReply { images: ImageCatalog::entries().to_vec() }, StatusCode::OK)
}

async fn ask_helper(state: &AppState, machine: &str) -> HelperImagesAnswer {
    let call = AgentCall {
        timeout: Some(Duration::from_secs(HELPER_TIMEOUT_SECONDS)),
        ..Default::default()
    };
    let Ok(reply) = state.agent_client.call(machine, "GET", "/v1/images", call).await else {
        return HelperImagesAnswer::Unreachable;
    };
    if reply.status == MISSING_ROUTE_STATUS {
        return HelperImagesAnswer::OldHelper;
    }
    if reply.status != 200 {
        return HelperImagesAnswer::Unreachable;
    }
    match HelperImage::parse(reply.json.as_ref()) {
        Some(images) => HelperImagesAnswer::Answered(images),
        None => HelperImagesAnswer::Unreachable,
    }
}

async fn for_machine(
    State(state): State<AppState>,
    Path(id): Path<String>,
    request: Request,
) -> Result<Response, ApiFailure> {
    let _caller = operator_read(&state, request.headers())?;
    let ip = remote_ip(&request);
    limit(&state, "images", &ip, READS_PER_MINUTE, WINDOW_SECS)?;
    if !Ids::is_valid(&id) {
        return Err(ApiFailure::not_found());
    }
    let summary = match state.machines.get(&id, state.now()) {
        Ok(s) => s,
        Err(MachineError::NotFound) => return Err(ApiFailure::not_found()),
        Err(MachineError::Database(e)) => return Err(ApiFailure::from(e)),
        Err(_) => return Err(ApiFailure::internal()),
    };
    let answer = if summary.state == OFFLINE_STATE {
        HelperImagesAnswer::Unreachable
    } else {
        ask_helper(&state, &id).await
    };
    json_response(&MachineImagesReply::merge(&answer, ImageCatalog::entries()), StatusCode::OK)
}
