//! Changing a machine's settings after it was added (`Machines/MachineSettingsRoutes.swift`).

use crate::http::{json_response, operator_write, read_body, ApiFailure};
use crate::state::AppState;
use axum::extract::{Path, Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::patch;
use axum::Router;
use root_core::{Ids, MachineSettings as CoreSettings, MachineSettingsPatch};
use root_store::{MachineError, MachineSettings as StoreSettings};
use std::collections::HashMap;

pub fn router() -> Router<AppState> {
    Router::new().route("/api/machines/:id/settings", patch(change))
}

fn to_core(s: &StoreSettings) -> CoreSettings {
    serde_json::to_value(s)
        .and_then(serde_json::from_value)
        .unwrap_or_default()
}

fn to_store(s: &CoreSettings) -> StoreSettings {
    serde_json::to_value(s)
        .and_then(serde_json::from_value)
        .unwrap_or_default()
}

fn current_settings(state: &AppState, id: &str) -> Result<CoreSettings, ApiFailure> {
    let summary = match state.machines.get(id, state.now()) {
        Ok(s) => s,
        Err(MachineError::NotFound) => return Err(ApiFailure::not_found()),
        Err(MachineError::Database(e)) => return Err(ApiFailure::from(e)),
        Err(_) => return Err(ApiFailure::internal()),
    };
    Ok(summary.settings.as_ref().map(to_core).unwrap_or_default())
}

fn rename_if_requested(state: &AppState, id: &str, name: Option<&str>) -> Result<(), ApiFailure> {
    let Some(name) = name else {
        return Ok(());
    };
    match state.machines.rename(id, name) {
        Ok(()) => Ok(()),
        Err(MachineError::Exists) => {
            Err(ApiFailure::conflict("machine_exists", "another machine already has that name"))
        }
        Err(MachineError::NotFound) => Err(ApiFailure::not_found()),
        Err(MachineError::Database(e)) => Err(ApiFailure::from(e)),
    }
}

async fn change(
    State(state): State<AppState>,
    Path(id): Path<String>,
    request: Request,
) -> Result<Response, ApiFailure> {
    let caller = operator_write(&state, request.headers())?;
    if !Ids::is_valid(&id) {
        return Err(ApiFailure::not_found());
    }
    let (parts, body) = request.into_parts();
    let bytes = read_body(&parts.headers, body).await?;
    let patch = MachineSettingsPatch::parse(&bytes)?;
    let current = current_settings(&state, &id)?;
    let next = patch.applying(&current)?;
    rename_if_requested(&state, &id, patch.name.as_deref())?;
    state.machine_settings.save(&to_store(&next), &id)?;
    let mut detail = HashMap::new();
    detail.insert("fields".to_owned(), patch.changed.join(","));
    state.audit.record(&caller.name, "machine.settings", Some(&id), &detail, state.now())?;
    let updated = state.machines.get(&id, state.now()).map_err(|e| match e {
        MachineError::NotFound => ApiFailure::not_found(),
        MachineError::Database(db) => ApiFailure::from(db),
        _ => ApiFailure::internal(),
    })?;
    let builds = state.helper_update.offered_builds();
    let enriched = crate::machines::enrich_machine_summary(&state.remote_machines, &builds, &updated)
        .map_err(|_| ApiFailure::internal())?;
    json_response(&enriched, StatusCode::OK)
}
