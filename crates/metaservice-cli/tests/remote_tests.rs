//! Mock-HTTP (`axum`) integration tests for `metaservice_cli::remote`.
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use metaservice_cli::remote::{
    load_state, merge_ingress, scrub_secret, CfClient, RemoteConfig, RemoteError,
    CLOUDFLARED_TOKEN_FILE, EXIT_CODE_ROLLED_BACK, REMOTE_STATE_FILE,
};
use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;

#[derive(Default)]
struct MockCf {
    user_verify_ok: bool,
    fail_dns_create: bool,
    fail_token_fetch: bool,
    existing_ingress: Vec<Value>,
    saved_ingress: Mutex<Option<Vec<Value>>>,
    deleted_tunnels: Mutex<Vec<String>>,
    deleted_dns: Mutex<Vec<String>>,
}

async fn spawn_mock_cf(mock: Arc<MockCf>) -> String {
    let app = Router::new()
        .route("/user/tokens/verify", get(|State(m): State<Arc<MockCf>>| async move {
            if m.user_verify_ok {
                (StatusCode::OK, Json(json!({ "success": true, "result": { "status": "active" } })))
            } else {
                (StatusCode::UNAUTHORIZED, Json(json!({ "success": false, "errors": [{ "message": "not user token" }] })))
            }
        }))
        .route("/accounts/:acct/tokens/verify", get(|| async {
            (StatusCode::OK, Json(json!({ "success": true, "result": { "status": "active" } })))
        }))
        .route("/zones/:zone", get(|| async {
            (StatusCode::OK, Json(json!({ "success": true, "result": { "id": "zone-1" } })))
        }))
        .route("/accounts/:acct/cfd_tunnel", post(|| async {
            (StatusCode::OK, Json(json!({ "success": true, "result": { "id": "tun-123" } })))
        }))
        .route("/accounts/:acct/cfd_tunnel/:id", get(|| async {
            (StatusCode::OK, Json(json!({ "success": true, "result": { "id": "tun-123", "status": "healthy" } })))
        }))
        .route("/accounts/:acct/cfd_tunnel/:id", delete(|State(m): State<Arc<MockCf>>, axum::extract::Path((_a, id)): axum::extract::Path<(String, String)>| async move {
            m.deleted_tunnels.lock().unwrap().push(id);
            (StatusCode::OK, Json(json!({ "success": true, "result": {} })))
        }))
        .route("/accounts/:acct/cfd_tunnel/:id/configurations", get(|State(m): State<Arc<MockCf>>| async move {
            (StatusCode::OK, Json(json!({ "success": true, "result": { "config": { "ingress": m.existing_ingress } } })))
        }))
        .route("/accounts/:acct/cfd_tunnel/:id/configurations", put(|State(m): State<Arc<MockCf>>, Json(body): Json<Value>| async move {
            let ing = body["config"]["ingress"].as_array().cloned().unwrap_or_default();
            *m.saved_ingress.lock().unwrap() = Some(ing);
            (StatusCode::OK, Json(json!({ "success": true, "result": {} })))
        }))
        .route("/accounts/:acct/cfd_tunnel/:id/token", get(|State(m): State<Arc<MockCf>>| async move {
            if m.fail_token_fetch {
                (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "success": false, "errors": [{ "message": "token boom" }] })))
            } else {
                (StatusCode::OK, Json(json!({ "success": true, "result": "cf-tunnel-secret-token" })))
            }
        }))
        .route("/zones/:zone/dns_records", post(|State(m): State<Arc<MockCf>>| async move {
            if m.fail_dns_create {
                (StatusCode::BAD_REQUEST, Json(json!({ "success": false, "errors": [{ "message": "dns boom" }] })))
            } else {
                (StatusCode::OK, Json(json!({ "success": true, "result": { "id": "dns-456" } })))
            }
        }))
        .route("/zones/:zone/dns_records/:id", delete(|State(m): State<Arc<MockCf>>, axum::extract::Path((_z, id)): axum::extract::Path<(String, String)>| async move {
            m.deleted_dns.lock().unwrap().push(id);
            (StatusCode::OK, Json(json!({ "success": true, "result": {} })))
        }))
        .with_state(mock);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{addr}")
}

fn test_cfg(base: String, state_dir: &Path) -> RemoteConfig {
    RemoteConfig {
        api_base: base,
        api_token: "cf-super-secret-api-token".into(),
        account_id: "acct-1".into(),
        zone_id: "zone-1".into(),
        hostname: "meta.ruvio.site".into(),
        service_url: "http://127.0.0.1:9102".into(),
        tunnel_name: "metaservice-remote".into(),
        state_dir: state_dir.to_path_buf(),
    }
}

#[test]
fn scrub_secret_replaces_every_occurrence() {
    let scrubbed = scrub_secret("bearer tok123 failed for tok123", "tok123");
    assert_eq!(scrubbed, "bearer *** failed for ***");
}

#[test]
fn merge_ingress_preserves_other_hostnames_and_keeps_catchall_last() {
    let existing = vec![
        json!({ "hostname": "join.ruvio.site", "service": "http://127.0.0.1:9105" }),
        json!({ "hostname": "meta.ruvio.site", "service": "http://127.0.0.1:9999" }),
        json!({ "service": "http_status:404" }),
    ];
    let merged = merge_ingress(&existing, "meta.ruvio.site", "http://127.0.0.1:9102");
    assert_eq!(merged.len(), 3);
    assert_eq!(merged[0]["hostname"], "join.ruvio.site");
    assert_eq!(merged[1]["hostname"], "meta.ruvio.site");
    assert_eq!(merged[1]["service"], "http://127.0.0.1:9102");
    assert_eq!(merged[2]["service"], "http_status:404");
}

#[tokio::test]
async fn verify_token_supports_user_and_account_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let mock_user = Arc::new(MockCf { user_verify_ok: true, ..Default::default() });
    let client1 = CfClient::new(test_cfg(spawn_mock_cf(mock_user).await, dir.path())).unwrap();
    assert!(client1.check().await.unwrap().contains("user"));

    let mock_acct = Arc::new(MockCf { user_verify_ok: false, ..Default::default() });
    let client2 = CfClient::new(test_cfg(spawn_mock_cf(mock_acct).await, dir.path())).unwrap();
    assert!(client2.check().await.unwrap().contains("account"));
}

#[tokio::test]
async fn up_preserves_ingress_writes_0600_files_and_down_cleans_up() {
    let dir = tempfile::tempdir().unwrap();
    let mock = Arc::new(MockCf {
        user_verify_ok: true,
        existing_ingress: vec![
            json!({ "hostname": "join.ruvio.site", "service": "http://127.0.0.1:9105" }),
            json!({ "service": "http_status:404" }),
        ],
        ..Default::default()
    });
    let client = CfClient::new(test_cfg(spawn_mock_cf(mock.clone()).await, dir.path())).unwrap();

    let state = client.up().await.unwrap();
    assert_eq!(state.tunnel_id.as_deref(), Some("tun-123"));
    assert_eq!(state.dns_record_id.as_deref(), Some("dns-456"));

    // Verify ingress preserved join.ruvio.site
    let saved = mock.saved_ingress.lock().unwrap().clone().unwrap();
    assert!(saved.iter().any(|r| r["hostname"] == "join.ruvio.site"));
    assert!(saved.iter().any(|r| r["hostname"] == "meta.ruvio.site"));

    // Verify 0600 permissions on state + token files
    let state_mode = std::fs::metadata(dir.path().join(REMOTE_STATE_FILE)).unwrap().permissions().mode() & 0o777;
    let tok_mode = std::fs::metadata(dir.path().join(CLOUDFLARED_TOKEN_FILE)).unwrap().permissions().mode() & 0o777;
    assert_eq!(state_mode, 0o600);
    assert_eq!(tok_mode, 0o600);
    assert_eq!(std::fs::read_to_string(dir.path().join(CLOUDFLARED_TOKEN_FILE)).unwrap(), "cf-tunnel-secret-token");

    // Status reports configured
    let st = client.status().await.unwrap();
    assert_eq!(st["configured"], true);
    assert_eq!(st["tunnel_id"], "tun-123");

    // Down deletes DNS & tunnel and removes local files
    client.down().await.unwrap();
    assert_eq!(*mock.deleted_dns.lock().unwrap(), vec!["dns-456"]);
    assert_eq!(*mock.deleted_tunnels.lock().unwrap(), vec!["tun-123"]);
    assert!(load_state(&dir.path().join(REMOTE_STATE_FILE)).is_none());
}

#[tokio::test]
async fn up_rolls_back_on_mid_flight_failure_with_exit_code_3() {
    let dir = tempfile::tempdir().unwrap();
    let mock = Arc::new(MockCf {
        user_verify_ok: true,
        fail_dns_create: true,
        ..Default::default()
    });
    let client = CfClient::new(test_cfg(spawn_mock_cf(mock.clone()).await, dir.path())).unwrap();

    let err = client.up().await.unwrap_err();
    assert!(matches!(err, RemoteError::RolledBack(_)));
    assert_eq!(err.exit_code(), EXIT_CODE_ROLLED_BACK);
    assert_eq!(*mock.deleted_tunnels.lock().unwrap(), vec!["tun-123"]);
    assert!(load_state(&dir.path().join(REMOTE_STATE_FILE)).is_none());
}

#[tokio::test]
async fn up_rolls_back_dns_and_tunnel_when_token_fetch_fails() {
    let dir = tempfile::tempdir().unwrap();
    let mock = Arc::new(MockCf {
        user_verify_ok: true,
        fail_token_fetch: true,
        ..Default::default()
    });
    let client = CfClient::new(test_cfg(spawn_mock_cf(mock.clone()).await, dir.path())).unwrap();

    let err = client.up().await.unwrap_err();
    assert_eq!(err.exit_code(), EXIT_CODE_ROLLED_BACK);
    assert_eq!(*mock.deleted_dns.lock().unwrap(), vec!["dns-456"]);
    assert_eq!(*mock.deleted_tunnels.lock().unwrap(), vec!["tun-123"]);
}

#[test]
fn plan_outputs_non_mutating_summary_without_token() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = test_cfg("http://127.0.0.1:1".into(), dir.path());
    let client = CfClient::new(cfg).unwrap();
    let plan = client.plan();
    assert!(plan.contains("meta.ruvio.site"));
    assert!(plan.contains("http://127.0.0.1:9102"));
    assert!(!plan.contains("cf-super-secret-api-token"));
}

#[tokio::test]
async fn status_reports_unconfigured_when_no_state_file() {
    let dir = tempfile::tempdir().unwrap();
    let client = CfClient::new(test_cfg("http://127.0.0.1:1".into(), dir.path())).unwrap();
    let st = client.status().await.unwrap();
    assert_eq!(st["configured"], false);
}

#[tokio::test]
async fn down_is_noop_when_no_state_file() {
    let dir = tempfile::tempdir().unwrap();
    let client = CfClient::new(test_cfg("http://127.0.0.1:1".into(), dir.path())).unwrap();
    assert!(client.down().await.is_ok());
}

#[test]
fn scrub_secret_handles_empty_secret_safely() {
    assert_eq!(scrub_secret("hello world", ""), "hello world");
}

#[test]
fn merge_ingress_handles_empty_existing_list() {
    let merged = merge_ingress(&[], "meta.ruvio.site", "http://127.0.0.1:9102");
    assert_eq!(merged.len(), 2);
    assert_eq!(merged[0]["hostname"], "meta.ruvio.site");
    assert_eq!(merged[1]["service"], "http_status:404");
}

#[tokio::test]
async fn error_messages_scrub_api_token() {
    let dir = tempfile::tempdir().unwrap();
    let app = Router::new().route("/user/tokens/verify", get(|| async {
        (StatusCode::UNAUTHORIZED, Json(json!({ "success": false, "errors": [{ "message": "bad token cf-super-secret-api-token" }] })))
    })).route("/accounts/:acct/tokens/verify", get(|| async {
        (StatusCode::UNAUTHORIZED, Json(json!({ "success": false, "errors": [{ "message": "bad token cf-super-secret-api-token" }] })))
    }));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap(); });

    let client = CfClient::new(test_cfg(format!("http://{addr}"), dir.path())).unwrap();
    let err = client.verify_token().await.unwrap_err().to_string();
    assert!(!err.contains("cf-super-secret-api-token"), "token leaked: {err}");
    assert!(err.contains("***"));
}
