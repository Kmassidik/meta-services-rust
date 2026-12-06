//! "Clean the computer too" in the Remove dialog (`Machines/MachineLeaveRoutes.swift`).
//! Asks the machine's helper to take MetaService off that computer with the sudo password
//! provided in this request only (never logged, audited, or kept).

use crate::agent_client::AgentCall;
use crate::http::{json_response, limit, operator_write, read_body, remote_ip, ApiFailure};
use crate::state::AppState;
use axum::extract::{Path, Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::post;
use axum::Router;
use root_core::Ids;
use root_store::MachineError;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::Duration;

pub const LEAVES_PER_MINUTE: usize = 6;
pub const LONGEST_PASSWORD: usize = 256;
pub const HELPER_SECONDS: u64 = 75;
pub const HELPER_PATH: &str = "/v1/leave";
const WINDOW_SECS: f64 = 60.0;

pub fn router() -> Router<AppState> {
    Router::new().route("/api/machines/:id/leave", post(leave))
}

/// What the helper's answer means for the panel. Pure function so the wording is tested.
pub fn outcome(status: u16, error_code: Option<&str>, message: Option<&str>) -> Result<(), ApiFailure> {
    match (status, error_code) {
        (200, _) => Ok(()),
        (409, Some("leave_failed")) => Err(ApiFailure::conflict(
            "leave_failed",
            message.unwrap_or("the computer could not be cleaned"),
        )),
        (404, Some("not_joined")) => Err(ApiFailure::conflict(
            "not_joined",
            "this computer was not added through Share a PC, so there is nothing to clean on it",
        )),
        (404, _) => Err(ApiFailure::conflict(
            "old_helper",
            "this computer's helper is too old to clean itself",
        )),
        _ => Err(ApiFailure::new(
            StatusCode::BAD_GATEWAY,
            "unreachable",
            "the computer did not answer, so nothing was cleaned",
        )),
    }
}

fn extract_password(body: &[u8]) -> String {
    let Ok(Value::Object(map)) = serde_json::from_slice::<Value>(body) else {
        return String::new();
    };
    map.get("sudo_password")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned()
}

fn result_code(result: &Result<(), ApiFailure>) -> &str {
    match result {
        Ok(()) => "ok",
        Err(failure) => &failure.code,
    }
}

async fn leave(
    State(state): State<AppState>,
    Path(id): Path<String>,
    request: Request,
) -> Result<Response, ApiFailure> {
    let caller = operator_write(&state, request.headers())?;
    let ip = remote_ip(&request);
    limit(&state, "machine-leave", &ip, LEAVES_PER_MINUTE, WINDOW_SECS)?;
    if !Ids::is_valid(&id) {
        return Err(ApiFailure::not_found());
    }
    let (parts, body) = request.into_parts();
    let bytes = read_body(&parts.headers, body).await?;
    let password = extract_password(&bytes);
    if password.len() > LONGEST_PASSWORD || password.contains('\n') {
        return Err(ApiFailure::invalid("the password is not acceptable"));
    }
    match state.machines.get(&id, state.now()) {
        Ok(_) => {}
        Err(MachineError::NotFound) => return Err(ApiFailure::not_found()),
        Err(MachineError::Database(e)) => return Err(ApiFailure::from(e)),
        Err(_) => return Err(ApiFailure::internal()),
    }
    let call = AgentCall {
        body: Some(json!({ "sudo_password": password })),
        timeout: Some(Duration::from_secs(HELPER_SECONDS)),
        ..Default::default()
    };
    let reply = state.agent_client.call(&id, "POST", HELPER_PATH, call).await.ok();
    let decided = match reply {
        Some(ref r) => {
            let err_obj = r.json.as_ref().and_then(|j| j.get("error")).and_then(Value::as_object);
            let code = err_obj.and_then(|o| o.get("code")).and_then(Value::as_str);
            let msg = err_obj.and_then(|o| o.get("message")).and_then(Value::as_str);
            outcome(r.status, code, msg)
        }
        None => outcome(0, None, None),
    };
    let mut detail = HashMap::new();
    detail.insert("result".to_owned(), result_code(&decided).to_owned());
    state.audit.record(&caller.name, "machine.leave", Some(&id), &detail, state.now())?;
    decided?;
    json_response(&json!({ "leaving": true }), StatusCode::OK)
}
