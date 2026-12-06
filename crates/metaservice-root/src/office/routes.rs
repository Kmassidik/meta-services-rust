//! HTTP routes for Office SNMP bandwidth.

use crate::http::{json_response, limit, operator_read, ApiFailure, RemoteIp};
use crate::state::AppState;
use axum::extract::{Extension, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use root_store::telemetry_store::NetUsageRange;
use serde::Deserialize;

pub const OFFICE_READS_PER_MIN: usize = 30;
const WINDOW_SECS: f64 = 60.0;

#[derive(Debug, Deserialize)]
struct RangeQuery {
    range: Option<String>,
}

#[derive(Debug, Deserialize)]
struct DaysQuery {
    days: Option<String>,
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/office/bandwidth", get(get_bandwidth))
        .route("/api/office/bandwidth/daily", get(get_bandwidth_daily))
        .route("/api/office/bandwidth/interfaces", get(get_interfaces))
}

fn parse_days(raw: Option<&str>) -> Result<usize, ApiFailure> {
    match raw {
        None | Some("30") => Ok(30),
        Some("7") => Ok(7),
        _ => Err(ApiFailure::invalid("days must be 7 or 30")),
    }
}

async fn get_bandwidth(
    State(state): State<AppState>,
    Extension(ip): Extension<RemoteIp>,
    headers: HeaderMap,
    Query(query): Query<RangeQuery>,
) -> Result<Response, ApiFailure> {
    let _ = operator_read(&state, &headers)?;
    limit(&state, "office-bandwidth", &ip.0, OFFICE_READS_PER_MIN, WINDOW_SECS)?;
    let range = NetUsageRange::parse(query.range.as_deref())
        .ok_or_else(|| ApiFailure::invalid("range must be today, month, or 30d"))?;
    let reply = state.office.usage(range).map_err(|_| ApiFailure::internal())?;
    json_response(&reply, StatusCode::OK)
}

async fn get_bandwidth_daily(
    State(state): State<AppState>,
    Extension(ip): Extension<RemoteIp>,
    headers: HeaderMap,
    Query(query): Query<DaysQuery>,
) -> Result<Response, ApiFailure> {
    let _ = operator_read(&state, &headers)?;
    limit(&state, "office-bandwidth-daily", &ip.0, OFFICE_READS_PER_MIN, WINDOW_SECS)?;
    let days = parse_days(query.days.as_deref())?;
    let reply = state.office.daily(days).map_err(|_| ApiFailure::internal())?;
    json_response(&reply, StatusCode::OK)
}

async fn get_interfaces(
    State(state): State<AppState>,
    Extension(ip): Extension<RemoteIp>,
    headers: HeaderMap,
) -> Result<Response, ApiFailure> {
    let _ = operator_read(&state, &headers)?;
    limit(&state, "office-bandwidth-interfaces", &ip.0, OFFICE_READS_PER_MIN, WINDOW_SECS)?;
    let reply = state.office.interfaces().await;
    json_response(&reply, StatusCode::OK)
}
