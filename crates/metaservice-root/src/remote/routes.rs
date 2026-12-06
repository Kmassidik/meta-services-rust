//! HTTP routes for Connect, Verify, Fix, Plan, Install, and Remove
//! (`Root/Remote/RemoteRoutes.swift` + `Root/Remote/RemoteInstallRoutes.swift`).

use crate::http::{
    json_response, limit, operator_read, operator_write, read_body, remote_ip, ApiFailure,
};
use crate::remote::removal::RemovalError;
use crate::remote::tunnels::TunnelStatus;
use crate::state::AppState;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{Request, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use axum::Router;
use root_core::remote::missing::remote_fix_request::RemoteFixRequest;
use root_core::remote::remote_requests::{
    PlanRequest, ProbeRequest, RemoteAddRequest, RemoteRemoveRequest, VerifyRequest,
};
use root_core::Ids;
use root_store::RemoteMachine;
use serde::Serialize;

const PROBES_PER_MINUTE: usize = 10;
const VERIFIES_PER_MINUTE: usize = 6;
const FIXES_PER_MINUTE: usize = 3;
const PLANS_PER_MINUTE: usize = 20;
const INSTALLS_PER_MINUTE: usize = 3;
const REMOVALS_PER_MINUTE: usize = 6;
const WINDOW_SECONDS: f64 = 60.0;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/remote/probe", post(probe))
        .route("/api/remote/verify", post(verify))
        .route("/api/remote/fix", post(fix))
        .route("/api/remote/key", get(key))
        .route("/api/remote/plan", post(plan))
        .route("/api/remote/installs", post(start_install))
        .route("/api/remote/installs/:id", get(install_progress))
        .route("/api/remote/machines", get(list_machines))
        .route("/api/remote/machines/:name/remove", post(remove_machine))
}

async fn probe(State(state): State<AppState>, request: Request<Body>) -> Result<Response, ApiFailure> {
    let caller = operator_write(&state, request.headers())?;
    let ip = remote_ip(&request);
    limit(&state, "remote-probe", &ip, PROBES_PER_MINUTE, WINDOW_SECONDS)?;
    let (parts, body) = request.into_parts();
    let bytes = read_body(&parts.headers, body).await?;
    let parsed = ProbeRequest::new(&bytes).map_err(|e| ApiFailure::invalid(e.message))?;
    let result = state
        .remote
        .probe(&parsed.target, &caller.name)
        .await
        .map_err(|e| e.api())?;
    json_response(&result, StatusCode::OK)
}

async fn verify(State(state): State<AppState>, request: Request<Body>) -> Result<Response, ApiFailure> {
    let caller = operator_write(&state, request.headers())?;
    let ip = remote_ip(&request);
    limit(&state, "remote-verify", &ip, VERIFIES_PER_MINUTE, WINDOW_SECONDS)?;
    let (parts, body) = request.into_parts();
    let bytes = read_body(&parts.headers, body).await?;
    let parsed = VerifyRequest::new(&bytes).map_err(|e| ApiFailure::invalid(e.message))?;
    let result = state
        .remote
        .verify(&parsed, &caller.name)
        .await
        .map_err(|e| e.api())?;
    json_response(&result, StatusCode::OK)
}

async fn fix(State(state): State<AppState>, request: Request<Body>) -> Result<Response, ApiFailure> {
    let caller = operator_write(&state, request.headers())?;
    let ip = remote_ip(&request);
    limit(&state, "remote-fix", &ip, FIXES_PER_MINUTE, WINDOW_SECONDS)?;
    let (parts, body) = request.into_parts();
    let bytes = read_body(&parts.headers, body).await?;
    let parsed = RemoteFixRequest::new(&bytes).map_err(|e| ApiFailure::invalid(e.message))?;
    let result = state
        .remote_fix
        .fix(parsed, &caller.name)
        .await
        .map_err(|e| e.api())?;
    json_response(&result, StatusCode::OK)
}

async fn key(State(state): State<AppState>, request: Request<Body>) -> Result<Response, ApiFailure> {
    let _ = operator_read(&state, request.headers())?;
    let public_key = state.remote.parent_public_key().map_err(|e| e.api())?;
    json_response(&PublicKeyResponse { public_key }, StatusCode::OK)
}

async fn plan(State(state): State<AppState>, request: Request<Body>) -> Result<Response, ApiFailure> {
    let _ = operator_write(&state, request.headers())?;
    let ip = remote_ip(&request);
    limit(&state, "remote-plan", &ip, PLANS_PER_MINUTE, WINDOW_SECONDS)?;
    let (parts, body) = request.into_parts();
    let bytes = read_body(&parts.headers, body).await?;
    let parsed = PlanRequest::new(&bytes).map_err(|e| ApiFailure::invalid(e.message))?;
    let preview = state.remote_installs.plan(&parsed).map_err(|e| e.api())?;
    json_response(&preview, StatusCode::OK)
}

async fn start_install(
    State(state): State<AppState>,
    request: Request<Body>,
) -> Result<Response, ApiFailure> {
    let caller = operator_write(&state, request.headers())?;
    let ip = remote_ip(&request);
    limit(&state, "remote-install", &ip, INSTALLS_PER_MINUTE, WINDOW_SECONDS)?;
    let (parts, body) = request.into_parts();
    let bytes = read_body(&parts.headers, body).await?;
    let parsed = RemoteAddRequest::new(&bytes).map_err(|e| ApiFailure::invalid(e.message))?;
    let id = state
        .remote_installs
        .start(parsed, &caller.name)
        .map_err(|e| e.api())?;
    json_response(&StartedResponse { id }, StatusCode::ACCEPTED)
}

async fn install_progress(
    State(state): State<AppState>,
    Path(id): Path<String>,
    request: Request<Body>,
) -> Result<Response, ApiFailure> {
    let _ = operator_read(&state, request.headers())?;
    let job = state
        .remote_installs
        .job(&id)
        .ok_or_else(ApiFailure::not_found)?;
    json_response(&job, StatusCode::OK)
}

async fn list_machines(
    State(state): State<AppState>,
    request: Request<Body>,
) -> Result<Response, ApiFailure> {
    let _ = operator_read(&state, request.headers())?;
    let records = state
        .remote_machines
        .all()
        .map_err(ApiFailure::from)?;
    let machines = records
        .into_iter()
        .map(|record| {
            let tunnel = state.tunnels.status(&record.machine);
            ListedMachine::from_record(record, tunnel)
        })
        .collect();
    json_response(&ListedMachinesResponse { machines }, StatusCode::OK)
}

async fn remove_machine(
    State(state): State<AppState>,
    Path(name): Path<String>,
    request: Request<Body>,
) -> Result<Response, ApiFailure> {
    let caller = operator_write(&state, request.headers())?;
    let ip = remote_ip(&request);
    limit(&state, "remote-remove", &ip, REMOVALS_PER_MINUTE, WINDOW_SECONDS)?;
    if !Ids::is_valid(&name) {
        return Err(ApiFailure::not_found());
    }
    let (parts, body) = request.into_parts();
    let bytes = read_body(&parts.headers, body).await?;
    let parsed = RemoteRemoveRequest::new(&bytes).map_err(|e| ApiFailure::invalid(e.message))?;
    state
        .remote_installs
        .remove(&name, &parsed, &caller.name)
        .await
        .map_err(|err| match err {
            RemovalError::Remote(f) => f.api(),
            RemovalError::Install(f) => {
                ApiFailure::new(StatusCode::BAD_GATEWAY, "remote_removal_failed", f.0)
            }
        })?;
    Response::builder()
        .status(StatusCode::NO_CONTENT)
        .body(Body::empty())
        .map_err(|_| ApiFailure::internal())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PublicKeyResponse {
    public_key: String,
}

#[derive(Serialize)]
struct StartedResponse {
    id: String,
}

#[derive(Serialize)]
struct ListedMachinesResponse {
    machines: Vec<ListedMachine>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ListedMachine {
    machine: String,
    host: String,
    ssh_port: i64,
    ssh_user: String,
    level: String,
    #[serde(rename = "box")]
    box_dir: String,
    agent_port: i64,
    engine: String,
    has_key: bool,
    tunnel: Option<TunnelStatus>,
}

impl ListedMachine {
    fn from_record(record: RemoteMachine, tunnel: Option<TunnelStatus>) -> Self {
        Self {
            machine: record.machine,
            host: record.host,
            ssh_port: record.ssh_port,
            ssh_user: record.ssh_user,
            level: record.level,
            box_dir: record.box_dir,
            agent_port: record.agent_port,
            engine: record.engine,
            has_key: record.key_name.is_some(),
            tunnel,
        }
    }
}
