//! The agent-listener half of the contract (`Root/Machines/AgentRoutes.swift`): enroll,
//! heartbeat, helper build download. No session guard: machines authenticate themselves.

use crate::machines::ApiError;
use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use ms_core::{Clock, SecretBox, Throttle, Tokens};
use root_core::{EnrollRequest, IPv4};
use root_store::{AuditStore, EnrollmentStore, MachineError, MachineStore, RemoteMachineStore};
use serde_json::json;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

pub const ENROLL_PER_MINUTE: usize = 10;
const ENROLL_WINDOW_SECONDS: f64 = 60.0;
const BAD_TOKEN_LIMIT: usize = 10;
const BAD_TOKEN_WINDOW_SECONDS: f64 = 60.0;
const BEARER_PREFIX: &str = "Bearer ";
pub const BUILD_HEADER: &str = "X-Helper-Build";

/// Work the heartbeat kicks off after recording facts; implementations must not block.
pub trait HeartbeatHooks: Send + Sync {
    fn apply_pending_ssh_keys(&self, machine: &str);
    fn start_pending_apps(&self, machine: &str);
}

pub struct NoHooks;

impl HeartbeatHooks for NoHooks {
    fn apply_pending_ssh_keys(&self, _machine: &str) {}
    fn start_pending_apps(&self, _machine: &str) {}
}

pub struct AgentService {
    pub machines: MachineStore,
    pub enrollments: EnrollmentStore,
    pub audit: AuditStore,
    pub remote_machines: RemoteMachineStore,
    pub secrets: Arc<SecretBox>,
    pub clock: Arc<dyn Clock>,
    pub throttle: Throttle,
    pub hooks: Arc<dyn HeartbeatHooks>,
    pub helper_build: PathBuf,
}

pub fn agent_router() -> Router<Arc<AgentService>> {
    Router::new()
        .route("/v1/agents/enroll", post(enroll))
        .route("/v1/agents/heartbeat", post(heartbeat))
        .route("/v1/agents/build", get(build))
}

fn remote_ip(addr: &SocketAddr) -> String {
    addr.ip().to_string()
}

fn internal<E>(_: E) -> ApiError {
    ApiError::internal()
}

fn detail(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
}

async fn enroll(
    State(svc): State<Arc<AgentService>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    body: Bytes,
) -> Result<Response, ApiError> {
    let ip = remote_ip(&addr);
    let key = format!("enroll:{ip}");
    if !svc.throttle.allow(&key, ENROLL_PER_MINUTE, ENROLL_WINDOW_SECONDS) {
        return Err(ApiError::too_many());
    }
    let request = EnrollRequest::parse(&body).map_err(|e| ApiError::bad_request(e.message))?;
    let now = svc.clock.now_secs();
    let actor = format!("agent:{}", request.name);
    let consumed = svc
        .enrollments
        .consume(&request.enrollment_token, &request.name, Some(&ip), now)
        .map_err(internal)?;
    if !consumed {
        svc.audit.record(&actor, "machine.enroll_refused", None, &detail(&[("from", &ip)]), now).map_err(internal)?;
        return Err(ApiError::unauthorized("enrollment refused"));
    }
    let machine_token = Tokens::random();
    let command_token = Tokens::random();
    let sealed = svc.secrets.seal(&command_token).map_err(internal)?;
    let enrolled = svc.machines.enroll(&request.name, &Tokens::sha256_hex(&machine_token), &sealed, Some(&ip), now);
    match enrolled {
        Ok(()) => {}
        Err(MachineError::Exists) => {
            return Err(ApiError::new(StatusCode::CONFLICT, "machine_exists", "a machine with that name is already enrolled"))
        }
        Err(other) => return Err(internal(other)),
    }
    svc.audit.record(&actor, "machine.enroll", Some(&request.name), &detail(&[("from", &ip)]), now).map_err(internal)?;
    let reply = json!({
        "machine_token": machine_token,
        "command_token": command_token,
        "heartbeat_seconds": root_store::MachineStates::HEARTBEAT_SECONDS,
    });
    Ok(Json(reply).into_response())
}

/// Resolves the machine id behind a `Bearer` machine token, locking out addresses with too many bad tokens.
fn machine_from(svc: &AgentService, headers: &HeaderMap, ip: &str) -> Result<String, ApiError> {
    let lock_key = format!("badtoken:{ip}");
    if svc.throttle.is_full(&lock_key, BAD_TOKEN_LIMIT) {
        return Err(ApiError::too_many());
    }
    let header = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok());
    let Some(token) = header.and_then(|h| h.strip_prefix(BEARER_PREFIX)) else {
        svc.throttle.allow(&lock_key, BAD_TOKEN_LIMIT, BAD_TOKEN_WINDOW_SECONDS);
        return Err(ApiError::unauthorized("machine token required"));
    };
    let found = svc.machines.authenticate(&Tokens::sha256_hex(token)).map_err(internal)?;
    let Some(machine) = found else {
        svc.throttle.allow(&lock_key, BAD_TOKEN_LIMIT, BAD_TOKEN_WINDOW_SECONDS);
        return Err(ApiError::unauthorized("unknown machine token"));
    };
    Ok(machine)
}

/// A machine reporting through its SSH tunnel arrives from loopback: its recorded address stays.
fn reported_address(svc: &AgentService, machine: &str, ip: &str) -> Option<String> {
    let tunneled = IPv4::is_loopback(ip) && matches!(svc.remote_machines.get(machine), Ok(Some(_)));
    (!tunneled).then(|| ip.to_owned())
}

async fn heartbeat(
    State(svc): State<Arc<AgentService>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<StatusCode, ApiError> {
    let ip = remote_ip(&addr);
    let machine = machine_from(&svc, &headers, &ip)?;
    let parsed = root_core::HeartbeatRequest::parse(&body).map_err(|e| ApiError::bad_request(e.message))?;
    let mut beat: root_store::HeartbeatRequest =
        serde_json::from_slice(&body).map_err(|_| ApiError::bad_request("heartbeat shape refused"))?;
    for (store_w, core_w) in beat.workloads.iter_mut().zip(parsed.workloads.into_iter()) {
        store_w.stopped_reason = core_w.stopped_reason.map(|r| root_store::StoppedReasonReport {
            exit_code: r.exit_code,
            log_tail: r.log_tail,
            code: r.code,
            message: r.message,
            used_gb: r.used_gb,
            limit_gb: r.limit_gb,
        });
    }
    let reported = reported_address(&svc, &machine, &ip);
    svc.machines
        .record_heartbeat(&machine, &beat, reported.as_deref(), svc.clock.now_secs())
        .map_err(internal)?;
    svc.hooks.apply_pending_ssh_keys(&machine);
    svc.hooks.start_pending_apps(&machine);
    Ok(StatusCode::NO_CONTENT)
}

async fn build(
    State(svc): State<Arc<AgentService>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    machine_from(&svc, &headers, &remote_ip(&addr))?;
    let bytes = tokio::fs::read(&svc.helper_build).await.map_err(|_| ApiError::not_found())?;
    let digest = Tokens::sha256_hex(&bytes);
    let response = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(BUILD_HEADER, digest)
        .body(Body::from(bytes))
        .map_err(internal)?;
    Ok(response)
}

#[cfg(test)]
#[path = "agent_routes_tests.rs"]
mod tests;
