//! HTTP routes for Security: overview, events, and ban-status (120/min).

use crate::http::{json_response, limit, operator_read, ApiFailure, RemoteIp};
use crate::state::AppState;
use axum::extract::{Extension, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use root_store::security_store::{
    SecurityEventType, SecurityQuery, SecurityRange, DEFAULT_EVENTS_PAGE_SIZE,
    MAX_EVENTS_PAGE_SIZE,
};
use serde::Deserialize;
use serde_json::json;

pub const SECURITY_READS_PER_MIN: usize = 120;
const WINDOW_SECS: f64 = 60.0;

#[derive(Debug, Deserialize)]
struct OverviewQuery {
    range: Option<String>,
}

#[derive(Debug, Deserialize)]
struct EventsQueryParams {
    range: Option<String>,
    machine: Option<String>,
    #[serde(rename = "type")]
    event_type: Option<String>,
    q: Option<String>,
    page: Option<String>,
    page_size: Option<String>,
}

#[derive(Debug, Deserialize)]
struct BanStatusQuery {
    machine: Option<String>,
    address: Option<String>,
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/security/overview", get(get_overview))
        .route("/api/security/events", get(get_events))
        .route("/api/security/ban-status", get(get_ban_status))
        .route("/api/security/audit", get(get_audit))
}

fn parse_range(raw: Option<&str>) -> Result<SecurityRange, ApiFailure> {
    let Some(text) = raw else {
        return Ok(SecurityRange::Day);
    };
    SecurityRange::parse(text)
        .ok_or_else(|| ApiFailure::invalid("range must be 1h, 6h, 12h, 24h, 7d, 30d, or 90d"))
}

fn parse_event_type(raw: Option<&str>) -> Result<Option<SecurityEventType>, ApiFailure> {
    let Some(text) = raw.filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    SecurityEventType::parse(text)
        .map(Some)
        .ok_or_else(|| ApiFailure::invalid("unknown security event type"))
}

fn parse_positive(raw: Option<&str>, default: usize, max: usize, name: &str) -> Result<usize, ApiFailure> {
    let Some(text) = raw.filter(|s| !s.is_empty()) else {
        return Ok(default);
    };
    let n: usize = text
        .parse()
        .map_err(|_| ApiFailure::invalid(format!("{name} must be a positive integer")))?;
    if n == 0 || n > max {
        return Err(ApiFailure::invalid(format!("{name} out of range")));
    }
    Ok(n)
}

async fn get_overview(
    State(state): State<AppState>,
    Extension(ip): Extension<RemoteIp>,
    headers: HeaderMap,
    Query(query): Query<OverviewQuery>,
) -> Result<Response, ApiFailure> {
    let _ = operator_read(&state, &headers)?;
    limit(&state, "security-overview", &ip.0, SECURITY_READS_PER_MIN, WINDOW_SECS)?;
    let range = parse_range(query.range.as_deref())?;
    let reply = state.security.overview(range).map_err(|_| ApiFailure::internal())?;
    json_response(&reply, StatusCode::OK)
}

async fn get_events(
    State(state): State<AppState>,
    Extension(ip): Extension<RemoteIp>,
    headers: HeaderMap,
    Query(params): Query<EventsQueryParams>,
) -> Result<Response, ApiFailure> {
    let _ = operator_read(&state, &headers)?;
    limit(&state, "security-events", &ip.0, SECURITY_READS_PER_MIN, WINDOW_SECS)?;
    let range = parse_range(params.range.as_deref())?;
    let event_type = parse_event_type(params.event_type.as_deref())?;
    let page = parse_positive(params.page.as_deref(), 1, 10_000, "page")?;
    let page_size = parse_positive(
        params.page_size.as_deref(),
        DEFAULT_EVENTS_PAGE_SIZE,
        MAX_EVENTS_PAGE_SIZE,
        "page_size",
    )?;
    let query = SecurityQuery {
        range,
        machine: params.machine.unwrap_or_default(),
        event_type,
        text: params.q.unwrap_or_default(),
        page,
        page_size,
    };
    let reply = state.security.events(&query).map_err(|_| ApiFailure::internal())?;
    json_response(&reply, StatusCode::OK)
}

async fn get_ban_status(
    State(state): State<AppState>,
    Extension(ip): Extension<RemoteIp>,
    headers: HeaderMap,
    Query(query): Query<BanStatusQuery>,
) -> Result<Response, ApiFailure> {
    let _ = operator_read(&state, &headers)?;
    limit(&state, "security-ban-status", &ip.0, SECURITY_READS_PER_MIN, WINDOW_SECS)?;
    let machine = query.machine.as_deref().unwrap_or("");
    let address = query.address.as_deref().unwrap_or("");
    if machine.is_empty() || address.is_empty() {
        return Err(ApiFailure::invalid("machine and address are required"));
    }
    let answer = state.security.ban_status(machine, address).await;
    let body = json!({
        "banned": answer.as_deref() == Some("banned"),
        "reachable": answer.is_some(),
    });
    json_response(&body, StatusCode::OK)
}

#[derive(Debug, Deserialize)]
struct AuditQuery {
    machine: Option<String>,
}

/// The latest finished scan for every machine (or one machine): findings per check.
async fn get_audit(
    State(state): State<AppState>,
    Extension(ip): Extension<RemoteIp>,
    headers: HeaderMap,
    Query(query): Query<AuditQuery>,
) -> Result<Response, ApiFailure> {
    let _ = operator_read(&state, &headers)?;
    limit(&state, "security-audit", &ip.0, SECURITY_READS_PER_MIN, WINDOW_SECS)?;
    let scans = state
        .security_audit
        .store()
        .latest_per_machine()
        .map_err(|_| ApiFailure::internal())?;
    let scans = match query.machine.as_deref() {
        Some(name) => scans.into_iter().filter(|s| s.machine == name).collect::<Vec<_>>(),
        None => scans,
    };
    // The guardian schedule: the next scan is interval hours after the last one finished.
    let interval_hours = state.security_audit.interval_hours();
    let last_finished = scans.iter().map(|s| s.finished_at).max();
    let next_run_at = last_finished.map(|t| t + interval_hours * 3600);
    let reply = serde_json::json!({
        "interval_hours": interval_hours,
        "next_run_at": next_run_at,
        "scans": scans,
    });
    json_response(&reply, StatusCode::OK)
}
