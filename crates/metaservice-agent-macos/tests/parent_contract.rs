//! Contract tests verifying `metaservice-agent-macos` payloads match `metaservice-root`'s strict schemas.

use std::sync::Arc;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

use metaservice_agent_macos::apple_container::SimulatedEngine;
use metaservice_agent_macos::heartbeat::heartbeat_body;
use metaservice_agent_macos::http::{build_router, AppState};
use metaservice_agent_macos::state_files::StateFiles;

const TEST_TOKEN: &str = "contract-test-command-token";

fn make_router() -> (axum::Router, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("tempdir");
    let sf = StateFiles::new(dir.path().to_path_buf());
    sf.ensure_layout().expect("layout");
    let engine = Arc::new(SimulatedEngine::new());
    let state = AppState::new(engine, sf, TEST_TOKEN.to_string(), dir.path().join("sshd.log"));
    (build_router(state), dir)
}

async fn get_json(app: &axum::Router, path: &str) -> (StatusCode, serde_json::Value) {
    let req = Request::builder()
        .uri(path)
        .header("Authorization", format!("Bearer {TEST_TOKEN}"))
        .body(Body::empty())
        .expect("req");
    let resp = app.clone().oneshot(req).await.expect("resp");
    let status = resp.status();
    let bytes = resp.into_body().collect().await.expect("body").to_bytes();
    let json = serde_json::from_slice(&bytes).expect("valid json");
    (status, json)
}

#[test]
fn heartbeat_matches_root_facts_report_contract() {
    let body = heartbeat_body(9101);
    let facts = &body["facts"];
    assert_eq!(facts["os"], "macos");
    assert!(matches!(facts["arch"].as_str(), Some("arm64" | "aarch64" | "x86_64")));
    assert!(facts["cpu_cores"].as_i64().unwrap_or(0) >= 1);
    assert!(facts["ram_total_mb"].as_i64().unwrap_or(0) >= 1);
    assert!(facts["disk_total_gb"].as_i64().unwrap_or(0) >= 1, "FactsReport requires disk_total_gb >= 1");
    assert!(facts["free_ram_mb"].as_i64().unwrap_or(-1) >= 0);
    assert!(facts["free_disk_gb"].as_i64().unwrap_or(-1) >= 0);
    assert!(facts["agent_version"].is_string(), "FactsReport requires agent_version inside facts");
    assert!(facts["agent_build"].is_string(), "FactsReport requires agent_build inside facts");
    assert_eq!(facts["gpu"][0]["uses_system_memory"], true);
    assert_eq!(body["agent_port"], 9101);
}

#[tokio::test]
async fn stats_external_services_storage_and_ssh_match_root_contracts() {
    let (app, _dir) = make_router();

    // /health must be public and 200
    let health_resp = app
        .clone()
        .oneshot(Request::builder().uri("/health").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(health_resp.status(), StatusCode::OK);

    // /v1/stats must match MachineStats (including required `processes` array and unified-memory GPU nulls)
    let (status, stats) = get_json(&app, "/v1/stats").await;
    assert_eq!(status, StatusCode::OK);
    assert!(stats["taken_at"].is_string());
    assert!(stats["measuring"].is_boolean());
    assert!(stats["uptime_seconds"].is_u64());
    assert!(stats["cpu"]["core_count"].as_u64().unwrap_or(0) >= 1);
    assert!(stats["memory"]["total_bytes"].is_u64());
    assert!(stats["disks"].is_array());
    assert!(stats["network"]["received_total_bytes"].is_u64());
    assert!(stats["processes"].is_array(), "MachineStats requires `processes` array");
    assert!(stats["gpus"][0]["memory_total_bytes"].is_null(), "Unified-memory GPU must report null VRAM total");
    assert!(stats["gpus"][0]["memory_used_bytes"].is_null(), "Unified-memory GPU must report null VRAM used");

    // /v1/external-services must match ExternalServiceList (`services` + `warnings`)
    let (status, ext) = get_json(&app, "/v1/external-services").await;
    assert_eq!(status, StatusCode::OK);
    assert!(ext["services"].is_array());
    assert!(ext["warnings"].is_array(), "ExternalServiceList requires `warnings` array");

    // /v1/storage must match StoragePayload (`scanning: bool`)
    let (status, storage) = get_json(&app, "/v1/storage").await;
    assert_eq!(status, StatusCode::OK);
    assert!(storage["scanning"].is_boolean(), "StoragePayload requires `scanning` bool");

    // /v1/ssh-identities must return object `{identities, count, path}`
    let (status, ssh) = get_json(&app, "/v1/ssh-identities").await;
    assert_eq!(status, StatusCode::OK);
    assert!(ssh["identities"].is_array());
    assert!(ssh["count"].is_u64());
    assert!(ssh["path"].is_string());
}
