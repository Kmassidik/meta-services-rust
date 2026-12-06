//! "Update helper" on the machine page (`Update/HelperUpdateRoutes.swift`, `HelperUpdateFailure.swift`).

pub mod service;

pub use service::{HelperUpdateOffer, HelperUpdateService, HelperUpdater, NoopSshUpdater, SharedOffers};

use crate::http::{json_response, operator_write, ApiFailure};
use crate::state::AppState;
use axum::extract::{Path, Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::post;
use axum::Router;
use root_core::Ids;

pub const LOGIN_NEEDED_MESSAGE: &str =
    "MetaService cannot log in to this computer any more: add it again once, then updates will work.";
pub const OLD_HELPER_CANNOT_SELF_UPDATE_MESSAGE: &str =
    "This computer's helper is too old to update itself, and the panel has no SSH login on it (it joined through Share a PC). Remove it and join again once: from then on its helper updates itself from the Update helper button.";
pub const UP_TO_DATE_MESSAGE: &str =
    "This machine already runs the newest helper the parent has.";
pub const BUSY_MESSAGE: &str =
    "This machine is making or deleting a VM, or is already being updated. Wait until that is done.";

#[derive(Debug, Clone)]
pub enum HelperUpdateFailure {
    LoginNeeded,
    OldHelperCannotSelfUpdate,
    NoBuild(String),
    UpToDate,
    Busy,
    TooManyTries,
    NotFound,
    Api(ApiFailure),
}

impl HelperUpdateFailure {
    pub fn into_api(self) -> ApiFailure {
        match self {
            Self::LoginNeeded => ApiFailure::conflict("login_needed", LOGIN_NEEDED_MESSAGE),
            Self::OldHelperCannotSelfUpdate => {
                ApiFailure::conflict("old_helper", OLD_HELPER_CANNOT_SELF_UPDATE_MESSAGE)
            }
            Self::NoBuild(reason) => ApiFailure::conflict("no_build", &reason),
            Self::UpToDate => ApiFailure::conflict("up_to_date", UP_TO_DATE_MESSAGE),
            Self::Busy => ApiFailure::conflict("machine_busy", BUSY_MESSAGE),
            Self::TooManyTries => ApiFailure::too_many(),
            Self::NotFound => ApiFailure::not_found(),
            Self::Api(api) => api,
        }
    }

    pub fn audit_name(&self) -> &str {
        match self {
            Self::LoginNeeded => "login_needed",
            Self::OldHelperCannotSelfUpdate => "old_helper",
            Self::NoBuild(_) => "no_build",
            Self::UpToDate => "up_to_date",
            Self::Busy => "machine_busy",
            Self::TooManyTries => "rate_limited",
            Self::NotFound => "not_found",
            Self::Api(api) => &api.code,
        }
    }
}

pub fn router() -> Router<AppState> {
    Router::new().route("/api/machines/:id/update-helper", post(update))
}

async fn update(
    State(state): State<AppState>,
    Path(id): Path<String>,
    request: Request,
) -> Result<Response, ApiFailure> {
    let caller = operator_write(&state, request.headers())?;
    if !Ids::is_valid(&id) {
        return Err(ApiFailure::not_found());
    }
    let result = state
        .helper_update
        .update(&id, &caller.name)
        .await
        .map_err(HelperUpdateFailure::into_api)?;
    json_response(&result, StatusCode::OK)
}
