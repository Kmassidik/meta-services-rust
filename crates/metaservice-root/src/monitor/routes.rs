//! HTTP routes for Monitor: stats, history, latency, and network usage.

use super::history::MAX_HISTORY_POINTS;
use crate::http::{json_response, limit, operator_read, ApiFailure, RemoteIp};
use crate::state::AppState;
use axum::extract::{Extension, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use root_store::telemetry_store::{LatencyRange, NetSeriesRange, NetUsageRange};
use serde::Deserialize;

pub const STATS_READS_PER_MIN: usize = 120;
pub const HISTORY_READS_PER_MIN: usize = 30;
pub const LATENCY_READS_PER_MIN: usize = 30;
pub const NET_READS_PER_MIN: usize = 30;
const WINDOW_SECS: f64 = 60.0;

#[derive(Debug, Deserialize)]
struct StatsQuery {
    processes: Option<String>,
}

#[derive(Debug, Deserialize)]
struct HistoryQuery {
    points: Option<String>,
}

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
        .route("/api/machines/:id/stats", get(get_stats))
        .route("/api/machines/:id/stats/history", get(get_history))
        .route("/api/machines/:id/latency", get(get_latency))
        .route("/api/machines/:id/network/series", get(get_net_series))
        .route("/api/network/usage", get(get_net_usage))
        .route("/api/network/usage/daily", get(get_net_usage_daily))
}

fn parse_processes(raw: Option<&str>) -> Result<bool, ApiFailure> {
    match raw {
        None | Some("1") => Ok(true),
        Some("0") => Ok(false),
        _ => Err(ApiFailure::invalid("processes must be 0 or 1")),
    }
}

fn parse_points(raw: Option<&str>) -> Result<usize, ApiFailure> {
    let Some(text) = raw else {
        return Ok(MAX_HISTORY_POINTS);
    };
    if text.is_empty() || text.starts_with('0') || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ApiFailure::invalid("points must be between 1 and 360"));
    }
    let n: usize = text
        .parse()
        .map_err(|_| ApiFailure::invalid("points must be between 1 and 360"))?;
    if !(1..=MAX_HISTORY_POINTS).contains(&n) {
        return Err(ApiFailure::invalid("points must be between 1 and 360"));
    }
    Ok(n)
}

fn parse_days(raw: Option<&str>) -> Result<usize, ApiFailure> {
    match raw {
        None | Some("30") => Ok(30),
        Some("7") => Ok(7),
        _ => Err(ApiFailure::invalid("days must be 7 or 30")),
    }
}

async fn get_stats(
    State(state): State<AppState>,
    Extension(ip): Extension<RemoteIp>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<StatsQuery>,
) -> Result<Response, ApiFailure> {
    let _ = operator_read(&state, &headers)?;
    limit(&state, "machine-stats", &ip.0, STATS_READS_PER_MIN, WINDOW_SECS)?;
    let processes = parse_processes(query.processes.as_deref())?;
    let reply = state
        .shared_readings
        .reply(&id, processes)
        .await
        .map_err(|_| ApiFailure::not_found())?;
    json_response(&reply, StatusCode::OK)
}

async fn get_history(
    State(state): State<AppState>,
    Extension(ip): Extension<RemoteIp>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<HistoryQuery>,
) -> Result<Response, ApiFailure> {
    let _ = operator_read(&state, &headers)?;
    limit(&state, "machine-stats-history", &ip.0, HISTORY_READS_PER_MIN, WINDOW_SECS)?;
    let points = parse_points(query.points.as_deref())?;
    if state.machines.get(&id, state.now()).is_err() {
        return Err(ApiFailure::not_found());
    }
    let reply = state.stats_history.reply(&id, points);
    json_response(&reply, StatusCode::OK)
}

fn parse_latency_range(raw: Option<&str>) -> Result<LatencyRange, ApiFailure> {
    match raw {
        None | Some("1h") => Ok(LatencyRange::Hour),
        Some("24h") => Ok(LatencyRange::Day),
        Some("7d") => Ok(LatencyRange::Week),
        _ => Err(ApiFailure::invalid("range must be 1h, 24h, or 7d")),
    }
}

async fn get_latency(
    State(state): State<AppState>,
    Extension(ip): Extension<RemoteIp>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<RangeQuery>,
) -> Result<Response, ApiFailure> {
    let _ = operator_read(&state, &headers)?;
    limit(&state, "machine-latency", &ip.0, LATENCY_READS_PER_MIN, WINDOW_SECS)?;
    let range = parse_latency_range(query.range.as_deref())?;
    let series = state
        .latency
        .series(&id, range)
        .map_err(|_| ApiFailure::internal())?
        .ok_or_else(ApiFailure::not_found)?;
    json_response(&series, StatusCode::OK)
}

async fn get_net_series(
    State(state): State<AppState>,
    Extension(ip): Extension<RemoteIp>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<RangeQuery>,
) -> Result<Response, ApiFailure> {
    let _ = operator_read(&state, &headers)?;
    limit(&state, "machine-net-series", &ip.0, NET_READS_PER_MIN, WINDOW_SECS)?;
    let range = NetSeriesRange::parse(query.range.as_deref())
        .ok_or_else(|| ApiFailure::invalid("range must be 24h, 7d, or 30d"))?;
    let reply = state
        .net_usage
        .machine_series(&id, range)
        .map_err(|_| ApiFailure::internal())?
        .ok_or_else(ApiFailure::not_found)?;
    json_response(&reply, StatusCode::OK)
}

async fn get_net_usage(
    State(state): State<AppState>,
    Extension(ip): Extension<RemoteIp>,
    headers: HeaderMap,
    Query(query): Query<RangeQuery>,
) -> Result<Response, ApiFailure> {
    let _ = operator_read(&state, &headers)?;
    limit(&state, "network-usage", &ip.0, NET_READS_PER_MIN, WINDOW_SECS)?;
    let range = NetUsageRange::parse(query.range.as_deref())
        .ok_or_else(|| ApiFailure::invalid("range must be today, month, or 30d"))?;
    let reply = state.net_usage.usage(range).map_err(|_| ApiFailure::internal())?;
    json_response(&reply, StatusCode::OK)
}

async fn get_net_usage_daily(
    State(state): State<AppState>,
    Extension(ip): Extension<RemoteIp>,
    headers: HeaderMap,
    Query(query): Query<DaysQuery>,
) -> Result<Response, ApiFailure> {
    let _ = operator_read(&state, &headers)?;
    limit(&state, "network-usage-daily", &ip.0, NET_READS_PER_MIN, WINDOW_SECS)?;
    let days = parse_days(query.days.as_deref())?;
    let reply = state.net_usage.daily(days).map_err(|_| ApiFailure::internal())?;
    json_response(&reply, StatusCode::OK)
}
