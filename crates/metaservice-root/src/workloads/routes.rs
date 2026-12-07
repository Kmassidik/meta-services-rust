//! Operator routes for workloads and commands (`Workloads/WorkloadRoutes.swift`).

use super::service::{WorkloadAction, WorkloadError};
use crate::http::{json_response, limit, operator_read, operator_write, read_body, remote_ip, ApiFailure};
use crate::state::AppState;
use axum::extract::{Path, Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use axum::Router;
use root_core::{
    AppCatalog, ConfirmRequest, CreateWorkloadOperatorRequest, GpuBookingRefusal, Ids,
    ImageCatalog, ImageChoiceError, PlacementRefusal,
};
use root_store::{CommandRow, CommandStore, VmOriginInput};
use serde::Serialize;

pub const CREATES_PER_MINUTE: usize = 20;
pub const ACTIONS_PER_MINUTE: usize = 60;
pub const DEFAULT_COMMANDS_LIMIT: i64 = 30;
const WINDOW_SECS: f64 = 60.0;

#[derive(Serialize)]
struct CommandReply {
    command: CommandRow,
}

#[derive(Serialize)]
struct CommandsReply {
    commands: Vec<CommandRow>,
}

#[derive(Serialize)]
struct PlacementRefusalReply {
    error: PlacementRefusal,
}

#[derive(Serialize)]
struct GpuRefusalReply {
    error: GpuBookingRefusal,
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/workloads", post(create))
        .route("/api/machines/:id/workloads/:workload/start", post(start))
        .route("/api/machines/:id/workloads/:workload/stop", post(stop))
        .route("/api/machines/:id/workloads/:workload/delete", post(delete))
        .route("/api/commands", get(list_commands))
        .route("/api/commands/:id", get(show_command))
}

fn require_selectable(bundle: &str) -> Result<(), ApiFailure> {
    if AppCatalog::is_app(bundle) {
        return Ok(());
    }
    match ImageCatalog::choose(Some(bundle), ImageCatalog::entries()) {
        Ok(_) => Ok(()),
        Err(ImageChoiceError::NotAvailable { reason }) => {
            Err(ApiFailure::conflict("image_not_available", &reason))
        }
        Err(ImageChoiceError::Unknown) => {
            Err(ApiFailure::invalid("bundle is not one of the listed images"))
        }
    }
}

fn map_error(err: WorkloadError) -> Result<Response, ApiFailure> {
    match err {
        WorkloadError::Api(api) => Err(api),
        WorkloadError::Placement(refusal) => {
            json_response(&PlacementRefusalReply { error: refusal }, StatusCode::CONFLICT)
        }
        WorkloadError::GpuBooking(refusal) => {
            json_response(&GpuRefusalReply { error: refusal }, StatusCode::CONFLICT)
        }
    }
}

async fn create(State(state): State<AppState>, request: Request) -> Result<Response, ApiFailure> {
    let caller = operator_write(&state, request.headers())?;
    let ip = remote_ip(&request);
    limit(&state, "workload-create", &ip, CREATES_PER_MINUTE, WINDOW_SECS)?;
    let (parts, body) = request.into_parts();
    let bytes = read_body(&parts.headers, body).await?;
    let wish = CreateWorkloadOperatorRequest::parse(&bytes)?;
    require_selectable(&wish.bundle)?;
    let origin = VmOriginInput::panel(caller.name.clone(), Some(ip));
    match state.workloads.create(&caller.name, wish, origin).await {
        Ok(command) => json_response(&CommandReply { command }, StatusCode::ACCEPTED),
        Err(err) => map_error(err),
    }
}

async fn start(
    State(state): State<AppState>,
    Path((machine, workload)): Path<(String, String)>,
    request: Request,
) -> Result<Response, ApiFailure> {
    act(state, machine, workload, request, WorkloadAction::Start).await
}

async fn stop(
    State(state): State<AppState>,
    Path((machine, workload)): Path<(String, String)>,
    request: Request,
) -> Result<Response, ApiFailure> {
    act(state, machine, workload, request, WorkloadAction::Stop).await
}

async fn delete(
    State(state): State<AppState>,
    Path((machine, workload)): Path<(String, String)>,
    request: Request,
) -> Result<Response, ApiFailure> {
    act(state, machine, workload, request, WorkloadAction::Delete).await
}

async fn act(
    state: AppState,
    machine: String,
    workload: String,
    request: Request,
    action: WorkloadAction,
) -> Result<Response, ApiFailure> {
    let caller = operator_write(&state, request.headers())?;
    let ip = remote_ip(&request);
    limit(&state, "workload-act", &ip, ACTIONS_PER_MINUTE, WINDOW_SECS)?;
    if action == WorkloadAction::Delete {
        let (parts, body) = request.into_parts();
        let bytes = read_body(&parts.headers, body).await?;
        let _ = ConfirmRequest::parse(&bytes)?;
    }
    if !Ids::is_valid(&machine) || !Ids::is_valid(&workload) {
        return Err(ApiFailure::not_found());
    }
    let command = match state.workloads.act(&caller.name, &machine, &workload, action).await {
        Ok(cmd) => cmd,
        Err(err) => return map_error(err),
    };
    match action {
        WorkloadAction::Start => {}
        WorkloadAction::Stop => state.terminal.notify_workload_stopped(&machine, &workload),
        WorkloadAction::Delete => state.terminal.notify_workload_deleted(&machine, &workload),
    }
    json_response(&CommandReply { command }, StatusCode::ACCEPTED)
}

async fn list_commands(
    State(state): State<AppState>,
    request: Request,
) -> Result<Response, ApiFailure> {
    let _caller = operator_read(&state, request.headers())?;
    let limit_val = query_limit(request.uri()).clamp(1, CommandStore::MAX_PAGE);
    let commands = state.commands.recent(limit_val)?;
    json_response(&CommandsReply { commands }, StatusCode::OK)
}

async fn show_command(
    State(state): State<AppState>,
    Path(id): Path<String>,
    request: Request,
) -> Result<Response, ApiFailure> {
    let _caller = operator_read(&state, request.headers())?;
    if !Ids::is_valid(&id) {
        return Err(ApiFailure::not_found());
    }
    let Some(command) = state.commands.get(&id)? else {
        return Err(ApiFailure::not_found());
    };
    json_response(&CommandReply { command }, StatusCode::OK)
}

fn query_limit(uri: &axum::http::Uri) -> i64 {
    let Some(raw) = uri.query() else {
        return DEFAULT_COMMANDS_LIMIT;
    };
    for (k, v) in url::form_urlencoded::parse(raw.as_bytes()) {
        if k == "limit" {
            return v.parse::<i64>().unwrap_or(DEFAULT_COMMANDS_LIMIT);
        }
    }
    DEFAULT_COMMANDS_LIMIT
}
