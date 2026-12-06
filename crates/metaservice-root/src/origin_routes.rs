//! Who created a VM, in full (`Origins/OriginRoutes.swift`).
//! The record is read with its seal checked: `intact` is false when it no longer matches what the parent sealed.

use crate::http::{json_response, operator_read, ApiFailure};
use crate::state::AppState;
use axum::extract::{Path, Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use root_core::Ids;
use root_store::{iso_utc, VmCreatedBy, VmOriginRead, VmOriginSeal};
use serde::Serialize;

#[derive(Serialize)]
struct OriginReply {
    origin: Option<OriginView>,
}

#[derive(Serialize)]
struct OriginView {
    kind: &'static str,
    label: String,
    actor: String,
    person_name: Option<String>,
    token_prefix: Option<String>,
    client: Option<String>,
    source_ip: Option<String>,
    created_at: Option<String>,
    backfilled: bool,
    deleted_at: Option<String>,
    deleted_by: Option<String>,
    fingerprint: String,
    intact: bool,
}

pub fn router() -> Router<AppState> {
    Router::new().route("/api/machines/:id/workloads/:workload/origin", get(show))
}

fn view(read: VmOriginRead) -> OriginView {
    let record = &read.record;
    let input = &record.input;
    let created_by = VmCreatedBy::from_record(record, read.intact);
    OriginView {
        kind: input.kind.as_str(),
        label: created_by.label,
        actor: input.actor.clone(),
        person_name: input.person_name.clone(),
        token_prefix: input.token_prefix.clone(),
        client: match (&input.client_name, &input.client_version) {
            (Some(name), Some(version)) => Some(format!("{name} {version}")),
            (Some(name), None) => Some(name.clone()),
            _ => None,
        },
        source_ip: input.source_ip.clone(),
        created_at: record.created_at.map(iso_utc),
        backfilled: record.backfilled,
        deleted_at: record.deleted_at.map(iso_utc),
        deleted_by: record.deleted_by.clone(),
        fingerprint: VmOriginSeal::fingerprint(&record.seal),
        intact: read.intact,
    }
}

async fn show(
    State(state): State<AppState>,
    Path((machine, workload)): Path<(String, String)>,
    request: Request,
) -> Result<Response, ApiFailure> {
    let _caller = operator_read(&state, request.headers())?;
    if !Ids::is_valid(&machine) || !Ids::is_valid(&workload) {
        return Err(ApiFailure::not_found());
    }
    let found = state.origins.get(&machine, &workload)?;
    json_response(&OriginReply { origin: found.map(view) }, StatusCode::OK)
}
