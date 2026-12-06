//! Read-only in-container GPU check (`Workloads/GpuCheckService.swift` + `GpuCheckRoutes.swift`).

use crate::agent_client::{AgentCall, AgentClient};
use crate::http::{json_response, limit, operator_read, operator_write, remote_ip, ApiFailure};
use crate::state::AppState;
use axum::extract::{Path, Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use ms_core::{Clock, Throttle};
use root_core::{GpuCheckReply, Ids};
use root_store::{MachineError, MachineStore};
use std::sync::Arc;
use std::time::Duration;

pub const CHECKS_PER_MINUTE: usize = 30;
pub const HELPER_TIMEOUT_SECONDS: u64 = 20;
pub const SECONDS_BETWEEN_CHECKS: f64 = 5.0;
const WINDOW_SECS: f64 = 60.0;
const OFFLINE_STATE: &str = "offline";
const RUNNING_STATE: &str = "running";
const MISSING_ROUTE_STATUS: u16 = 404;
const NOT_RUNNING_STATUS: u16 = 409;

pub struct GpuCheckService {
    machines: MachineStore,
    client: AgentClient,
    throttle: Throttle,
    clock: Arc<dyn Clock>,
}

impl GpuCheckService {
    pub fn new(
        machines: MachineStore,
        client: AgentClient,
        throttle: Throttle,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self { machines, client, throttle, clock }
    }

    pub async fn check(&self, machine: &str, workload: &str) -> Result<GpuCheckReply, ApiFailure> {
        let summary = match self.machines.get(machine, self.clock.now_secs()) {
            Ok(s) => s,
            Err(MachineError::NotFound) => return Err(ApiFailure::not_found()),
            Err(MachineError::Database(e)) => return Err(ApiFailure::from(e)),
            Err(_) => return Err(ApiFailure::internal()),
        };
        let Some(found) = summary.workloads.iter().find(|w| w.id == workload) else {
            return Err(ApiFailure::not_found());
        };
        if !GpuCheckReply::can_have_gpu(&found.kind, &found.gpu_mode) {
            return Ok(GpuCheckReply::not_given());
        }
        if summary.state == OFFLINE_STATE {
            return Err(unreachable("the machine is offline"));
        }
        if found.state != RUNNING_STATE {
            return Err(ApiFailure::conflict(
                "not_running",
                "start it first: the GPU can only be checked inside a running container",
            ));
        }
        let key = format!("gpu-check:{machine}/{workload}");
        if !self.throttle.allow(&key, 1, SECONDS_BETWEEN_CHECKS) {
            return Err(ApiFailure::too_many());
        }
        self.ask(machine, workload).await
    }

    async fn ask(&self, machine: &str, workload: &str) -> Result<GpuCheckReply, ApiFailure> {
        let path = format!("/v1/workloads/{workload}/gpu-check");
        let call = AgentCall {
            timeout: Some(Duration::from_secs(HELPER_TIMEOUT_SECONDS)),
            ..Default::default()
        };
        let reply = self
            .client
            .call(machine, "POST", &path, call)
            .await
            .map_err(|_| unreachable("the machine did not answer"))?;
        match reply.status {
            200 => GpuCheckReply::parse(reply.json.as_ref())
                .ok_or_else(|| unreachable("the machine answered in a way the parent cannot read")),
            MISSING_ROUTE_STATUS => Err(ApiFailure::conflict(
                "not_supported",
                "this machine's helper is too old to check the GPU: update the helper first",
            )),
            NOT_RUNNING_STATUS => Err(ApiFailure::conflict(
                "not_running",
                "start it first: the GPU can only be checked inside a running container",
            )),
            _ => Err(unreachable("the machine could not check it")),
        }
    }
}

fn unreachable(message: &str) -> ApiFailure {
    ApiFailure::new(StatusCode::BAD_GATEWAY, "unreachable", message)
}

pub fn router() -> Router<AppState> {
    Router::new().route(
        "/api/machines/:id/workloads/:workload/gpu-check",
        get(check_get).post(check_post),
    )
}

async fn check_get(
    State(state): State<AppState>,
    Path((machine, workload)): Path<(String, String)>,
    request: Request,
) -> Result<Response, ApiFailure> {
    let _caller = operator_read(&state, request.headers())?;
    run_check(state, machine, workload, request).await
}

async fn check_post(
    State(state): State<AppState>,
    Path((machine, workload)): Path<(String, String)>,
    request: Request,
) -> Result<Response, ApiFailure> {
    let _caller = operator_write(&state, request.headers())?;
    run_check(state, machine, workload, request).await
}

async fn run_check(
    state: AppState,
    machine: String,
    workload: String,
    request: Request,
) -> Result<Response, ApiFailure> {
    let ip = remote_ip(&request);
    limit(&state, "gpu-check", &ip, CHECKS_PER_MINUTE, WINDOW_SECS)?;
    if !Ids::is_valid(&machine) || !Ids::is_valid(&workload) {
        return Err(ApiFailure::not_found());
    }
    let reply = state.gpu_check.check(&machine, &workload).await?;
    json_response(&reply, StatusCode::OK)
}
