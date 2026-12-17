//! Axum HTTP/WebSocket router for `metaservice-agent-macos` (OpenAPI v1.3.0).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;
use axum::extract::{Path, Query, State, WebSocketUpgrade};
use axum::extract::ws::{Message, WebSocket};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use parking_lot::Mutex;
use serde::Deserialize;

use crate::apfs_storage::scan_storage_root;
use crate::apple_container::ContainerEngine;
use crate::darwin_stats::{collect_stats, read_cpu_brand, read_cpu_cores, read_total_ram_bytes};
use crate::ledger::CommandLedger;
use crate::models::{
    CreateWorkloadRequest, ErrorResponse, ExternalService, FactsResponse, HealthResponse,
    LeaveResponse, SecurityEventsResponse, SshIdentity, StorageScanResponse, UpdateRequest,
    AGENT_PLATFORM, CONTRACT_VERSION,
};
use crate::security::{AuthError, AuthGuard, PfBan, SshFileTailSource};
use crate::self_update::validate_macos_update_binary;
use crate::state_files::StateFiles;

pub struct AppState {
    pub started_at: Instant,
    pub engine: Arc<dyn ContainerEngine>,
    pub state_files: StateFiles,
    pub auth: Mutex<AuthGuard>,
    pub ledger: Mutex<CommandLedger>,
    pub pf_ban: Mutex<PfBan>,
    pub ssh_tail: SshFileTailSource,
    pub storage_scan: Mutex<Option<StorageScanResponse>>,
}

impl AppState {
    pub fn new(
        engine: Arc<dyn ContainerEngine>,
        state_files: StateFiles,
        bearer_token: String,
        ssh_log_path: PathBuf,
    ) -> Arc<Self> {
        let saved_cmds = state_files
            .read_json(&state_files.commands_json_path())
            .unwrap_or_default();
        Arc::new(Self {
            started_at: Instant::now(),
            engine,
            state_files,
            auth: Mutex::new(AuthGuard::new(bearer_token)),
            ledger: Mutex::new(CommandLedger::from_vec(saved_cmds)),
            pf_ban: Mutex::new(PfBan::new()),
            ssh_tail: SshFileTailSource::new(ssh_log_path),
            storage_scan: Mutex::new(None),
        })
    }
}

pub fn build_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/health", get(handle_health))
        .route("/v1/health", get(handle_health))
        .route("/v1/facts", get(handle_facts))
        .route("/v1/stats", get(handle_stats))
        .route("/v1/inventory", get(handle_inventory))
        .route("/v1/workloads", get(handle_list_workloads).post(handle_create_workload))
        .route("/v1/workloads/:id", get(handle_get_workload).delete(handle_delete_workload))
        .route("/v1/workloads/:id/start", post(handle_start_workload))
        .route("/v1/workloads/:id/stop", post(handle_stop_workload))
        .route("/v1/commands/:id", get(handle_get_command))
        .route("/v1/storage", get(handle_get_storage))
        .route("/v1/storage/scan", post(handle_scan_storage))
        .route("/v1/images", get(handle_list_images))
        .route("/v1/security/events", get(handle_security_events))
        .route("/v1/security/ban-status", get(handle_ban_status))
        .route("/v1/ssh-identities", get(handle_ssh_identities))
        .route("/v1/external-services", get(handle_external_services))
        .route("/v1/external-services/:name", get(handle_external_service_one))
        .route("/v1/leave", post(handle_leave))
        .route("/v1/update", post(handle_update))
        .route("/v1/host-terminal", get(handle_host_terminal))
        .route("/v1/workloads/:id/terminal", get(handle_workload_terminal))
        .with_state(state)
}

fn require_auth(state: &AppState, headers: &HeaderMap) -> Result<(), Response> {
    let header_val = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok());
    let mut guard = state.auth.lock();
    match guard.verify_bearer(header_val, Utc::now()) {
        Ok(()) => Ok(()),
        Err(AuthError::Unauthorized) => Err(err_resp(StatusCode::UNAUTHORIZED, "unauthorized")),
        Err(AuthError::LockedOut) => Err(err_resp(StatusCode::TOO_MANY_REQUESTS, "auth locked out")),
    }
}

fn err_resp(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, Json(ErrorResponse { error: msg.into() })).into_response()
}

async fn handle_health(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    Json(HealthResponse {
        status: "ok".to_string(),
        contract_version: CONTRACT_VERSION.to_string(),
        platform: AGENT_PLATFORM.to_string(),
        engine: state.engine.engine_name().to_string(),
        uptime_seconds: state.started_at.elapsed().as_secs(),
    })
}

async fn handle_facts(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(r) = require_auth(&state, &headers) {
        return r;
    }
    let hostname = std::env::var("HOSTNAME").unwrap_or_else(|_| "macos-host".to_string());
    Json(FactsResponse {
        hostname,
        platform: AGENT_PLATFORM.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        cpu_brand: read_cpu_brand(),
        cpu_cores: read_cpu_cores(),
        total_ram_bytes: read_total_ram_bytes(),
        total_disk_bytes: 0,
        os_available_disk_gb: 0.0,
        engine: state.engine.engine_name().to_string(),
        contract_version: CONTRACT_VERSION.to_string(),
    })
    .into_response()
}

async fn handle_stats(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(r) = require_auth(&state, &headers) {
        return r;
    }
    let res = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        tokio::task::spawn_blocking(linux_shaped_stats),
    )
    .await;
    match res {
        Ok(Ok(body)) => Json(body).into_response(),
        _ => err_resp(StatusCode::GATEWAY_TIMEOUT, "stats collection timed out"),
    }
}

/// Builds stats in the Linux helper's shape (taken_at/measuring/uptime/cpu/memory/
/// disks/network/processes) so the parent's parser accepts it. Values come from
/// `collect_stats` plus `df` and `sysctl`.
fn linux_shaped_stats() -> serde_json::Value {
    let stats = collect_stats();
    let taken_at = chrono::Utc::now().to_rfc3339();
    let uptime_seconds = uptime_u64();
    let disks = disks_via_df();
    let (received_total, sent_total) = stats
        .network
        .iter()
        .fold((0u64, 0u64), |(rx, tx), i| (rx + i.rx_bytes, tx + i.tx_bytes));
    let (rx_bps, tx_bps) = net_speed_delta(received_total, sent_total);
    let memory = &stats.memory;
    let (load_one, load_five, load_fifteen) = load_avg_via_sysctl();
    let cpu_brand = read_cpu_brand();
    let (process_count, processes) = top_processes_via_ps();
    let (gpu_util, _gpu_mem_used) = gpu_stats_via_ioreg();
    let disk_io = disk_io_via_ioreg();
    let mut body = serde_json::json!({
        "taken_at": taken_at,
        "measuring": false,
        "uptime_seconds": uptime_seconds,
        "cpu": {
            "core_count": read_cpu_cores(),
            "total_percent": stats.cpu_percent,
            "cores_percent": null,
            "load": {"one": load_one, "five": load_five, "fifteen": load_fifteen},
            "breakdown": null,
        },
        "memory": {
            "total_bytes": memory.total_bytes,
            "used_bytes": memory.used_bytes,
            "cached_bytes": memory.cached_bytes,
            "free_bytes": memory.free_bytes,
            "swap_total_bytes": 0,
            "swap_used_bytes": 0,
        },
        "disks": disks,
        "network": {
            "received_total_bytes": received_total,
            "sent_total_bytes": sent_total,
            "received_bytes_per_second": rx_bps,
            "sent_bytes_per_second": tx_bps,
            "primary_interface": null,
            "primary_received_bytes_per_second": rx_bps,
            "primary_sent_bytes_per_second": tx_bps,
        },
        "gpus": [{
            "name": cpu_brand,
            "utilization_percent": gpu_util,
            "memory_used_bytes": null,
            "memory_total_bytes": null,
            "temperature_celsius": null,
            "vendor": "Apple",
        }],
        "process_count": process_count,
        "processes": processes,
    });
    if let Some((read_bps, write_bps)) = disk_io {
        body["disk_io"] = serde_json::json!({
            "read_bytes_per_second": read_bps,
            "write_bytes_per_second": write_bps,
        });
    }
    if let Some(wall) = &stats.wall_power {
        body["input_voltage"] = serde_json::json!(wall.volts);
        body["input_current"] = serde_json::json!(wall.amps);
        body["input_watts"] = serde_json::json!(wall.watts);
        body["power_watts"] = serde_json::json!(wall.watts);
    }
    if let Some(soc) = &stats.soc_power {
        body["cpu_power_watts"] = serde_json::json!(soc.cpu_watts);
        body["gpu_power_watts"] = serde_json::json!(soc.gpu_watts);
        if body.get("power_watts").is_none() {
            body["power_watts"] = serde_json::json!(soc.package_watts);
        }
    }
    body
}

/// Reads 1/5/15 minute load averages via `sysctl -n vm.loadavg`.
fn load_avg_via_sysctl() -> (Option<f64>, Option<f64>, Option<f64>) {
    let output = std::process::Command::new("/usr/sbin/sysctl")
        .args(["-n", "vm.loadavg"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default();
    let nums: Vec<f64> = output
        .replace(['{', '}'], " ")
        .split_whitespace()
        .filter_map(|t| t.parse::<f64>().ok())
        .collect();
    (nums.first().copied(), nums.get(1).copied(), nums.get(2).copied())
}

/// Reads Apple Silicon GPU `(utilization_percent, in_use_memory_bytes)` via `ioreg -c IOAccelerator`.
fn gpu_stats_via_ioreg() -> (Option<f64>, Option<u64>) {
    let Ok(out) = std::process::Command::new("/usr/sbin/ioreg")
        .args(["-r", "-d", "1", "-c", "IOAccelerator"])
        .output()
    else {
        return (None, None);
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let util = extract_ioreg_u64(&text, "\"Device Utilization %\"=").map(|v| v as f64);
    let mem = extract_ioreg_u64(&text, "\"In use system memory\"=");
    (util, mem)
}

/// Reads disk `(read_bytes_per_second, write_bytes_per_second)` via `ioreg -c IOBlockStorageDriver`.
fn disk_io_via_ioreg() -> Option<(f64, f64)> {
    static PREV_DISK: std::sync::Mutex<Option<(Instant, u64, u64)>> = std::sync::Mutex::new(None);
    let out = std::process::Command::new("/usr/sbin/ioreg")
        .args(["-c", "IOBlockStorageDriver", "-r", "-d", "1"])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let mut read_total: u64 = 0;
    let mut write_total: u64 = 0;
    for line in text.lines() {
        if let Some(v) = extract_ioreg_u64(line, "\"Bytes (Read)\"=") {
            read_total = read_total.saturating_add(v);
        }
        if let Some(v) = extract_ioreg_u64(line, "\"Bytes (Write)\"=") {
            write_total = write_total.saturating_add(v);
        }
    }
    let now = Instant::now();
    let mut guard = PREV_DISK.lock().unwrap_or_else(|e| e.into_inner());
    let speeds = if let Some((prev_at, prev_r, prev_w)) = *guard {
        let dt = now.duration_since(prev_at).as_secs_f64();
        if dt >= 0.2 {
            Some((
                read_total.saturating_sub(prev_r) as f64 / dt,
                write_total.saturating_sub(prev_w) as f64 / dt,
            ))
        } else {
            None
        }
    } else {
        None
    };
    *guard = Some((now, read_total, write_total));
    speeds
}

fn extract_ioreg_u64(text: &str, needle: &str) -> Option<u64> {
    let idx = text.find(needle)?;
    let rest = &text[idx + needle.len()..];
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse::<u64>().ok()
}

/// Computes `(rx_bytes_per_sec, tx_bytes_per_sec)` from the previous sample.
fn net_speed_delta(rx: u64, tx: u64) -> (Option<f64>, Option<f64>) {
    static PREV_NET: std::sync::Mutex<Option<(Instant, u64, u64)>> = std::sync::Mutex::new(None);
    let now = Instant::now();
    let mut guard = PREV_NET.lock().unwrap_or_else(|e| e.into_inner());
    let speeds = if let Some((prev_at, prev_rx, prev_tx)) = *guard {
        let dt = now.duration_since(prev_at).as_secs_f64();
        if dt >= 0.2 {
            (
                Some(rx.saturating_sub(prev_rx) as f64 / dt),
                Some(tx.saturating_sub(prev_tx) as f64 / dt),
            )
        } else {
            (None, None)
        }
    } else {
        (None, None)
    };
    *guard = Some((now, rx, tx));
    speeds
}

/// Reads `(total_process_count, top_20_processes)` via `/bin/ps` for the Live tab.
fn top_processes_via_ps() -> (i64, Vec<serde_json::Value>) {
    let Ok(out) = std::process::Command::new("/bin/ps")
        .args(["-axo", "pid=,user=,%cpu=,rss=,comm="])
        .output()
    else {
        return (0, Vec::new());
    };
    let mut rows: Vec<(f64, serde_json::Value)> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let pid: i64 = parts.next()?.parse().ok()?;
            let user = parts.next()?.to_string();
            let cpu: f64 = parts.next()?.parse().ok()?;
            let rss_kb: i64 = parts.next()?.parse().ok()?;
            let comm = parts.collect::<Vec<_>>().join(" ");
            let name = comm.rsplit('/').next().unwrap_or(&comm).to_string();
            if name.is_empty() {
                return None;
            }
            Some((
                cpu,
                serde_json::json!({
                    "pid": pid,
                    "name": name,
                    "user": user,
                    "cpu_percent": cpu,
                    "memory_bytes": rss_kb.saturating_mul(1024),
                }),
            ))
        })
        .collect();
    let total = rows.len() as i64;
    rows.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    (total, rows.into_iter().take(20).map(|(_, v)| v).collect())
}

/// Reads uptime seconds via sysctl `kern.boottime`.
fn uptime_u64() -> u64 {
    let output = std::process::Command::new("sysctl")
        .arg("-n")
        .arg("kern.boottime")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default();
    // Output: "{ sec = 1700000000, usec = 0 } ..."
    let secs: i64 = output
        .split("sec = ")
        .nth(1)
        .and_then(|rest| rest.split(',').next())
        .and_then(|num| num.trim().parse().ok())
        .unwrap_or(0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    (now - secs).max(0) as u64
}

/// Reads mounted disks via `df -k` (skip the header, take real filesystems).
fn disks_via_df() -> serde_json::Value {
    let output = std::process::Command::new("df")
        .arg("-k")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default();
    let mut disks = Vec::new();
    for line in output.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        // macOS df -k: Filesystem 512-blocks Used Avail Capacity iused ifree %iused Mounted
        // With -k the blocks are already 1K. Expect: fs total used avail cap mount (>= 6 cols).
        if cols.len() < 6 {
            continue;
        }
        let Some(mount_str) = cols.last() else { continue };
        let mount = mount_str.to_string();
        if !mount.starts_with('/')
            || mount == "/dev"
            || mount.starts_with("/System/Volumes/VM")
            || mount.starts_with("/System/Volumes/Preboot")
            || mount.starts_with("/System/Volumes/Update")
            || mount.starts_with("/System/Volumes/xarts")
            || mount.starts_with("/System/Volumes/iSCPreboot")
            || mount.starts_with("/System/Volumes/Hardware")
        {
            continue;
        }
        let total: u64 = cols[1].parse().unwrap_or(0);
        let used: u64 = cols[2].parse().unwrap_or(0);
        let free: u64 = cols[3].parse().unwrap_or(0);
        if total == 0 {
            continue;
        }
        let name = cols[0].to_string();
        let fs = "unknown".to_string();
        disks.push(serde_json::json!({
            "mount": mount, "name": name, "fs": fs,
            "total_bytes": total * 1024, "used_bytes": used * 1024, "free_bytes": free * 1024,
        }));
    }
    serde_json::Value::Array(disks)
}

/// Installed-package inventory for the parent's CVE matcher. Read-only.
async fn handle_inventory(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(r) = require_auth(&state, &headers) {
        return r;
    }
    // Project roots: the user's home, depth-limited in the collector (4 levels).
    let roots: Vec<std::path::PathBuf> = std::env::var_os("HOME")
        .map(|home| vec![std::path::PathBuf::from(home)])
        .unwrap_or_default();
    match tokio::time::timeout(
        std::time::Duration::from_secs(15),
        agent_common::inventory::collect("macos", &roots),
    )
    .await
    {
        Ok(inv) => Json(inv).into_response(),
        Err(_) => err_resp(StatusCode::GATEWAY_TIMEOUT, "inventory scan timed out"),
    }
}

async fn handle_list_workloads(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(r) = require_auth(&state, &headers) {
        return r;
    }
    match state.engine.list() {
        Ok(list) => Json(list).into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

async fn handle_create_workload(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<CreateWorkloadRequest>,
) -> Response {
    if let Err(r) = require_auth(&state, &headers) {
        return r;
    }
    let cmd_id = req
        .command_id
        .clone()
        .unwrap_or_else(|| format!("cmd-{}", Utc::now().timestamp_millis()));
    state
        .ledger
        .lock()
        .begin(cmd_id.clone(), "create_workload", Some(req.name.clone()));

    match state.engine.create(&req) {
        Ok(w) => {
            state.ledger.lock().finish(&cmd_id, "succeeded", None);
            let _ = state
                .state_files
                .write_json(&state.state_files.commands_json_path(), &state.ledger.lock().to_vec());
            (StatusCode::CREATED, Json(w)).into_response()
        }
        Err(e) => {
            state
                .ledger
                .lock()
                .finish(&cmd_id, "failed", Some(e.clone()));
            err_resp(StatusCode::BAD_REQUEST, e)
        }
    }
}

async fn handle_get_workload(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(r) = require_auth(&state, &headers) {
        return r;
    }
    match state.engine.inspect(&id) {
        Ok(w) => Json(w).into_response(),
        Err(e) => err_resp(StatusCode::NOT_FOUND, e),
    }
}

async fn handle_delete_workload(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(r) = require_auth(&state, &headers) {
        return r;
    }
    match state.engine.delete(&id) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => err_resp(StatusCode::NOT_FOUND, e),
    }
}

async fn handle_start_workload(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(r) = require_auth(&state, &headers) {
        return r;
    }
    match state.engine.start(&id) {
        Ok(w) => Json(w).into_response(),
        Err(e) => err_resp(StatusCode::NOT_FOUND, e),
    }
}

async fn handle_stop_workload(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(r) = require_auth(&state, &headers) {
        return r;
    }
    match state.engine.stop(&id) {
        Ok(w) => Json(w).into_response(),
        Err(e) => err_resp(StatusCode::NOT_FOUND, e),
    }
}

async fn handle_get_command(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(r) = require_auth(&state, &headers) {
        return r;
    }
    match state.ledger.lock().get(&id).cloned() {
        Some(rec) => Json(rec).into_response(),
        None => err_resp(StatusCode::NOT_FOUND, format!("command not found: {id}")),
    }
}

async fn handle_get_storage(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(r) = require_auth(&state, &headers) {
        return r;
    }
    let storage_path = state.state_files.storage_json_path();
    if let Ok(raw) = std::fs::read_to_string(&storage_path) {
        if let Ok(map) = serde_json::from_str::<serde_json::Value>(&raw) {
            return Json(serde_json::json!({ "scanning": false, "map": map })).into_response();
        }
    }
    Json(serde_json::json!({ "scanning": false })).into_response()
}

async fn handle_scan_storage(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(r) = require_auth(&state, &headers) {
        return r;
    }
    let scan = scan_storage_root(state.state_files.root(), 2);
    *state.storage_scan.lock() = Some(scan.clone());
    let _ = state
        .state_files
        .write_json(&state.state_files.storage_json_path(), &scan);
    Json(scan).into_response()
}

async fn handle_list_images(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(r) = require_auth(&state, &headers) {
        return r;
    }
    Json(vec!["ubuntu:24.04", "debian:12", "alpine:3.20"]).into_response()
}

#[derive(Deserialize)]
struct EventsQuery {
    cursor: Option<String>,
}

async fn handle_security_events(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<EventsQuery>,
) -> Response {
    if let Err(r) = require_auth(&state, &headers) {
        return r;
    }
    let tail = state.ssh_tail.clone();
    let cursor = q.cursor.clone();
    let res = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        tokio::task::spawn_blocking(move || {
            let ev = tail.read_since(cursor.as_deref());
            let baseline = read_macos_baseline();
            (ev, baseline)
        }),
    )
    .await;
    match res {
        Ok(Ok((Ok((cursor, events)), baseline))) => {
            let now = Utc::now();
            let mut pf = state.pf_ban.lock();
            for ev in &events {
                if ev.kind == "ssh_auth_failure" {
                    pf.record_failure(&ev.address, now);
                }
            }
            Json(serde_json::json!({
                "cursor": cursor,
                "reset": false,
                "events": events,
                "baseline": baseline,
            }))
            .into_response()
        }
        Ok(Ok((Err(e), _))) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e),
        _ => Json(serde_json::json!({
            "cursor": "offset:0",
            "reset": false,
            "events": [],
            "baseline": read_macos_baseline(),
        }))
        .into_response(),
    }
}

/// Reads macOS security baseline posture without sudo or blocking network calls.
fn read_macos_baseline() -> serde_json::Value {
    let password_login = read_sshd_password_login();
    let firewall = std::process::Command::new("/usr/libexec/ApplicationFirewall/socketfilterfw")
        .arg("--getglobalstate")
        .output()
        .ok()
        .and_then(|o| {
            let text = String::from_utf8_lossy(&o.stdout).to_lowercase();
            if text.contains("enabled") {
                Some(true)
            } else if text.contains("disabled") {
                Some(false)
            } else {
                None
            }
        });
    let auto_updates = std::process::Command::new("/usr/bin/defaults")
        .args(["read", "/Library/Preferences/com.apple.SoftwareUpdate", "AutomaticCheckEnabled"])
        .output()
        .ok()
        .and_then(|o| match String::from_utf8_lossy(&o.stdout).trim() {
            "1" | "true" => Some(true),
            "0" | "false" => Some(false),
            _ => None,
        });
    let pending_updates = std::process::Command::new("/usr/bin/defaults")
        .args(["read", "/Library/Preferences/com.apple.SoftwareUpdate", "LastRecommendedUpdatesAvailable"])
        .output()
        .ok()
        .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse::<u32>().ok());
    let starts_after_reboot = std::env::var("HOME")
        .ok()
        .map(|h| std::path::Path::new(&format!("{h}/Library/LaunchAgents/io.metaservice.agent.plist")).exists());
    let ban_tool = if std::path::Path::new("/sbin/pfctl").exists() {
        "running"
    } else {
        "not_available"
    };
    serde_json::json!({
        "password_login": password_login,
        "ban_tool": ban_tool,
        "firewall": firewall,
        "auto_updates": auto_updates,
        "starts_after_reboot": starts_after_reboot,
        "pending_updates": pending_updates,
    })
}

fn read_sshd_password_login() -> Option<bool> {
    let mut files = Vec::new();
    if let Ok(entries) = std::fs::read_dir("/etc/ssh/sshd_config.d") {
        let mut dropins: Vec<_> = entries.flatten().map(|e| e.path()).collect();
        dropins.sort();
        files.extend(dropins);
    }
    files.push(std::path::PathBuf::from("/etc/ssh/sshd_config"));
    for path in files {
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let mut parts = trimmed.split_whitespace();
            let Some(key) = parts.next() else { continue };
            let Some(val) = parts.next() else { continue };
            if key.eq_ignore_ascii_case("PasswordAuthentication") {
                return Some(val.eq_ignore_ascii_case("yes"));
            }
        }
    }
    None
}

#[derive(Deserialize)]
struct BanQuery {
    address: String,
}

async fn handle_ban_status(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<BanQuery>,
) -> Response {
    if let Err(r) = require_auth(&state, &headers) {
        return r;
    }
    let status = state.pf_ban.lock().ban_status(&q.address, Utc::now());
    Json(status).into_response()
}

async fn handle_ssh_identities(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(r) = require_auth(&state, &headers) {
        return r;
    }
    let home = std::env::var("HOME").unwrap_or_default();
    let path = format!("{home}/.ssh/authorized_keys");
    let identities: Vec<serde_json::Value> = std::fs::read_to_string(&path)
        .unwrap_or_default()
        .lines()
        .enumerate()
        .filter_map(|(idx, line)| {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                return None;
            }
            let parts: Vec<&str> = trimmed.split_whitespace().collect();
            let key_idx = parts.iter().position(|p| p.starts_with("ssh-") || p.starts_with("ecdsa-") || p.starts_with("sk-"))?;
            let key_type = parts[key_idx];
            let comment = parts.get(key_idx + 2).copied().unwrap_or("");
            Some(serde_json::json!({
                "id": format!("key-{}", idx + 1),
                "type": key_type,
                "comment": comment,
            }))
        })
        .collect();
    let count = identities.len();
    Json(serde_json::json!({
        "identities": identities,
        "count": count,
        "path": path,
    }))
    .into_response()
}

async fn handle_external_services(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if let Err(r) = require_auth(&state, &headers) {
        return r;
    }
    Json(serde_json::json!({ "services": [], "warnings": [] })).into_response()
}

async fn handle_external_service_one(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(name): Path<String>,
) -> Response {
    if let Err(r) = require_auth(&state, &headers) {
        return r;
    }
    err_resp(StatusCode::NOT_FOUND, format!("external service not found: {name}"))
}

async fn handle_leave(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(r) = require_auth(&state, &headers) {
        return r;
    }
    let state_dir = state.state_files.root().to_path_buf();
    let box_dir = state_dir.parent().unwrap_or(&state_dir).to_path_buf();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        if let Ok(home) = std::env::var("HOME") {
            let plist = format!("{home}/Library/LaunchAgents/io.metaservice.agent.plist");
            let uid = unsafe { libc::getuid() };
            let _ = std::process::Command::new("/bin/launchctl")
                .args(["bootout", &format!("gui/{uid}/io.metaservice.agent")])
                .status();
            let _ = std::fs::remove_file(&plist);
        }
        let _ = std::fs::remove_file(state_dir.join("agent.pid"));
        let _ = std::fs::remove_dir_all(&box_dir);
        std::process::exit(0);
    });
    Json(LeaveResponse {
        status: "accepted".to_string(),
        message: "leave scheduled".to_string(),
    })
    .into_response()
}

async fn handle_update(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<UpdateRequest>,
) -> Response {
    if let Err(r) = require_auth(&state, &headers) {
        return r;
    }
    match validate_macos_update_binary(std::path::Path::new(&req.binary_path), &req.expected_sha256) {
        Ok(sha) => {
            let src = std::path::PathBuf::from(&req.binary_path);
            let dst = std::env::current_exe().ok();
            let box_dir = state.state_files.root().parent().map(|p| p.to_path_buf());
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                if let Some(dst) = dst {
                    let _ = std::fs::copy(&src, &dst);
                }
                if let Some(box_dir) = box_dir {
                    let _ = std::process::Command::new("/bin/sh")
                        .arg(box_dir.join("start.sh"))
                        .current_dir(&box_dir)
                        .spawn();
                }
                std::process::exit(0);
            });
            Json(serde_json::json!({
                "status": "validated",
                "sha256": sha,
            }))
            .into_response()
        }
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

async fn handle_host_terminal(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    if let Err(r) = require_auth(&state, &headers) {
        return r;
    }
    ws.on_upgrade(|socket| terminal_pty_session(socket, None))
}

async fn handle_workload_terminal(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    ws: WebSocketUpgrade,
) -> Response {
    if let Err(r) = require_auth(&state, &headers) {
        return r;
    }
    ws.on_upgrade(move |socket| terminal_pty_session(socket, Some(id)))
}

async fn terminal_pty_session(mut socket: WebSocket, workload: Option<String>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut cmd = tokio::process::Command::new("/usr/bin/script");
    cmd.env("TERM", "xterm-256color");
    if let Some(home) = std::env::var_os("HOME") {
        cmd.current_dir(home);
    }
    cmd.args(["-q", "/dev/null"]);
    if let Some(id) = workload {
        cmd.args(["/usr/local/bin/container", "exec", "-it", &id, "/bin/sh"]);
    } else {
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".to_string());
        cmd.args([&shell, "-l"]);
    }
    cmd.stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let Ok(mut child) = cmd.spawn() else {
        let _ = socket.send(Message::Text("failed to start shell".to_string())).await;
        return;
    };
    let Some(mut stdin) = child.stdin.take() else { return };
    let Some(mut stdout) = child.stdout.take() else { return };
    let mut buf = [0u8; 4096];
    loop {
        tokio::select! {
            n = stdout.read(&mut buf) => {
                match n {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if socket.send(Message::Binary(buf[..n].to_vec())).await.is_err() {
                            break;
                        }
                    }
                }
            }
            msg = socket.recv() => {
                match msg {
                    // Text frames from metaservice-root are control JSON (`{"resize":[cols,rows]}`), never shell input.
                    Some(Ok(Message::Text(_))) => {}
                    Some(Ok(Message::Binary(b))) => {
                        if stdin.write_all(&b).await.is_err() || stdin.flush().await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Ping(p))) => {
                        let _ = socket.send(Message::Pong(p)).await;
                    }
                    Some(Ok(Message::Pong(_))) => {}
                    _ => break,
                }
            }
        }
    }
    let _ = child.kill().await;
}
