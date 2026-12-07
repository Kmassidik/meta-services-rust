//! `/api/machines`, `/api/enrollments`, `/api/audit` (`Root/Machines/OperatorRoutes.swift`).
//! Guards (session, CSRF) are composed by the caller; the caller's name arrives as an
//! `Extension<Operator>` and defaults to `operator` when absent.

use crate::helper_update::SharedOffers;
use super::ApiError;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post};
use axum::{Extension, Json, Router};
use ms_core::{iso8601_utc, Clock};
use root_core::{CreateEnrollmentRequest, HelperUpdateRules};
use root_store::{AuditStore, EnrollmentStore, MachineError, MachineStore, MachineSummary, RemoteMachineStore};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

pub const DEFAULT_AUDIT_PAGE: i64 = 50;
const DEFAULT_ACTOR: &str = "operator";

/// The signed-in operator, put into request extensions by the guard layer.
#[derive(Debug, Clone)]
pub struct Operator(pub String);

/// Cleanup owned by other modules (terminal sessions, machine settings) after a machine is forgotten.
pub trait MachineRemoved: Send + Sync {
    fn machine_removed(&self, machine: &str);
}

pub struct NoRemovalHooks;

impl MachineRemoved for NoRemovalHooks {
    fn machine_removed(&self, _machine: &str) {}
}

pub struct OperatorService {
    pub machines: MachineStore,
    pub remote_machines: RemoteMachineStore,
    pub enrollments: EnrollmentStore,
    pub audit: AuditStore,
    pub clock: Arc<dyn Clock>,
    pub removed: Arc<dyn MachineRemoved>,
    pub offers: Arc<dyn SharedOffers>,
}

pub fn operator_router() -> Router<Arc<OperatorService>> {
    operator_read_router().merge(operator_write_router())
}

pub fn operator_read_router() -> Router<Arc<OperatorService>> {
    Router::new()
        .route("/api/machines", get(list_machines))
        .route("/api/machines/:id", get(get_machine))
        .route("/api/audit", get(list_audit))
}

pub fn operator_write_router() -> Router<Arc<OperatorService>> {
    Router::new()
        .route("/api/machines/:id", delete(remove_machine))
        .route("/api/enrollments", post(create_enrollment))
}

fn internal<E>(_: E) -> ApiError {
    ApiError::internal()
}

fn actor_of(operator: Option<Extension<Operator>>) -> String {
    operator.map_or_else(|| DEFAULT_ACTOR.to_owned(), |Extension(o)| o.0)
}

pub fn enrich_machine_summary(
    remote_machines: &RemoteMachineStore,
    builds: &HashMap<String, String>,
    m: &MachineSummary,
) -> Result<Value, serde_json::Error> {
    let mut val = serde_json::to_value(m)?;
    let Some(obj) = val.as_object_mut() else {
        return Ok(val);
    };
    let update = HelperUpdateRules::decide(
        m.os.as_deref(),
        m.arch.as_deref(),
        m.agent_build.as_deref(),
        builds,
    );
    obj.insert("update".to_owned(), serde_json::to_value(update)?);
    let remote = remote_machines.get(&m.id).ok().flatten();
    obj.insert(
        "box".to_owned(),
        remote.as_ref().map_or(Value::Null, |r| Value::String(r.box_dir.clone())),
    );
    obj.insert(
        "agent_port".to_owned(),
        remote.as_ref().map_or(Value::Null, |r| Value::from(r.agent_port)),
    );
    let ruvio = match &m.bundle_version {
        Some(installed) => json!({
            "installed": installed,
            "pinned": Value::Null,
            "state": "on"
        }),
        None => Value::Null,
    };
    obj.insert("ruvio".to_owned(), ruvio);
    Ok(val)
}

fn enrich_machine(svc: &OperatorService, m: &MachineSummary) -> Result<Value, ApiError> {
    let builds: HashMap<String, String> = svc
        .offers
        .offers()
        .into_iter()
        .map(|(system, offer)| (system, offer.build))
        .collect();
    enrich_machine_summary(&svc.remote_machines, &builds, m).map_err(internal)
}

async fn list_machines(State(svc): State<Arc<OperatorService>>) -> Result<Json<Value>, ApiError> {
    let list = svc.machines.list(svc.clock.now_secs()).map_err(internal)?;
    let mut machines = Vec::with_capacity(list.len());
    for m in &list {
        machines.push(enrich_machine(&svc, m)?);
    }
    Ok(Json(json!({ "machines": machines })))
}

async fn get_machine(State(svc): State<Arc<OperatorService>>, Path(id): Path<String>) -> Result<Json<Value>, ApiError> {
    match svc.machines.get(&id, svc.clock.now_secs()) {
        Ok(machine) => Ok(Json(enrich_machine(&svc, &machine)?)),
        Err(MachineError::NotFound) => Err(ApiError::not_found()),
        Err(other) => Err(internal(other)),
    }
}

async fn remove_machine(
    State(svc): State<Arc<OperatorService>>,
    operator: Option<Extension<Operator>>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    if svc.remote_machines.get(&id).map_err(internal)?.is_some() {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "remote_machine",
            "this machine was installed over SSH: remove it with its login so MetaService is taken off that computer too, or choose to forget it only",
        ));
    }
    match svc.machines.remove(&id) {
        Ok(()) => {}
        Err(MachineError::NotFound) => return Err(ApiError::not_found()),
        Err(other) => return Err(internal(other)),
    }
    svc.removed.machine_removed(&id);
    let now = svc.clock.now_secs();
    svc.audit.record(&actor_of(operator), "machine.remove", Some(&id), &HashMap::new(), now).map_err(internal)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn create_enrollment(
    State(svc): State<Arc<OperatorService>>,
    operator: Option<Extension<Operator>>,
    body: Bytes,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let request = CreateEnrollmentRequest::parse(&body).map_err(|e| ApiError::bad_request(e.message))?;
    let now = svc.clock.now_secs();
    let made = svc.enrollments.create(&request.name, request.expected_ip.as_deref(), now);
    let (token, expires) = made.map_err(|e| match e {
        root_store::enrollments::EnrollmentError::MachineExists => {
            ApiError::new(StatusCode::CONFLICT, "machine_exists", "a machine with that name is already enrolled")
        }
        other => internal(other),
    })?;
    svc.audit.record(&actor_of(operator), "enrollment.create", Some(&request.name), &HashMap::new(), now).map_err(internal)?;
    let reply = json!({"name": request.name, "enrollment_token": token, "expires_at": iso8601_utc(expires)});
    Ok((StatusCode::CREATED, Json(reply)))
}

#[derive(Deserialize)]
struct AuditQuery {
    limit: Option<i64>,
    before: Option<i64>,
}

async fn list_audit(State(svc): State<Arc<OperatorService>>, Query(q): Query<AuditQuery>) -> Result<Json<Value>, ApiError> {
    let entries = svc.audit.list(q.limit.unwrap_or(DEFAULT_AUDIT_PAGE), q.before).map_err(internal)?;
    Ok(Json(json!({ "entries": entries })))
}

#[cfg(test)]
#[path = "operator_tests.rs"]
mod tests;
