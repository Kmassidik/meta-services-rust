//! In-process router and unit tests for Phase 2C routes and services.

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use metaservice_root::bundle_service::{stale_targets, BundleAutoPin};
use metaservice_root::config::RootConfig;
use metaservice_root::helper_update::service::push_outcome;
use metaservice_root::helper_update::HelperUpdateFailure;
use metaservice_root::job_maintenance::JobMaintenance;
use metaservice_root::machines::leave;
use metaservice_root::server::{agent_router, operator_router};
use metaservice_root::setup_gate::SetupGate;
use metaservice_root::ssh_key_service::passthrough_json;
use metaservice_root::state::{AppState, Services};
use ms_core::{FixedClock, SecretBox, Tokens};
use root_store::{
    CommandRow, Database, HeartbeatRequest, Migrations, SecurityDatabase, SqlValue, VmOriginInput,
};
use serde_json::{json, Value};
use std::sync::Arc;
use tempfile::TempDir;
use tower::ServiceExt;

const HOST: &str = "localhost:9100";
const ORIGIN: &str = "http://localhost:9100";
const TEST_NOW: i64 = 1_760_000_000;
const TEST_ED25519: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl test@laptop";

struct Fixture {
    _dir: TempDir,
    state: AppState,
    cookie: String,
    csrf: String,
}

impl Fixture {
    fn new() -> Self {
        let dir = TempDir::new().expect("tempdir");
        let db_path = dir.path().join("root.sqlite3");
        let sec_path = dir.path().join("security.sqlite3");
        let key_path = dir.path().join("secret.key");
        let bundle_dir = dir.path().join("bundles");
        std::fs::create_dir_all(&bundle_dir).expect("bundles dir");

        let db = Database::open(&db_path).expect("open db");
        Migrations::migrate(&db).expect("migrate");
        let sec = SecurityDatabase::open(&sec_path).expect("open sec");
        let secret_box = SecretBox::load_or_create(&key_path).expect("secret box");
        let clock = Arc::new(FixedClock::from_secs(TEST_NOW));

        let mut config = RootConfig::new(db_path.to_string_lossy().into_owned());
        config.bundle_directory = Some(bundle_dir.to_string_lossy().into_owned());
        let gate = SetupGate::new(None, "");
        let state = Arc::new(Services::new(config, db, sec, secret_box, clock, gate));

        let (token, csrf) = state.sessions.create("kurnia", TEST_NOW).expect("session");
        let cookie = format!("ms_session={token}");
        Self { _dir: dir, state, cookie, csrf }
    }

    fn req(&self, method: Method, uri: &str, body: Option<Value>, write: bool) -> Request<Body> {
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::HOST, HOST)
            .header(header::COOKIE, &self.cookie);
        if write {
            builder = builder
                .header(header::ORIGIN, ORIGIN)
                .header("x-csrf-token", &self.csrf);
        }
        match body {
            Some(val) => builder
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(val.to_string()))
                .expect("req"),
            None => builder.body(Body::empty()).expect("req"),
        }
    }

    async fn send(&self, request: Request<Body>) -> (StatusCode, Value) {
        let resp = operator_router(self.state.clone())
            .oneshot(request)
            .await
            .expect("oneshot");
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .expect("body");
        let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, json)
    }

    fn enroll_machine(&self, id: &str, ip: &str, online: bool) -> String {
        let machine_token = Tokens::random();
        let sealed = self.state.secret_box.seal("cmd-tok").expect("seal");
        let seen_at = if online { TEST_NOW } else { TEST_NOW - 600 };
        self.state
            .machines
            .enroll(id, &Tokens::sha256_hex(&machine_token), &sealed, Some(ip), seen_at)
            .expect("enroll");
        machine_token
    }

    fn add_vm_heartbeat(&self, machine: &str, workload: &str, state: &str) {
        let hb: HeartbeatRequest = serde_json::from_value(json!({
            "agent_port": 9101,
            "bundle_version": "1.0.0",
            "facts": {
                "os": "linux",
                "arch": "x86_64",
                "cpu_cores": 8,
                "ram_total_mb": 16384,
                "free_ram_mb": 8192,
                "disk_total_gb": 500,
                "free_disk_gb": 250,
                "capabilities": {"vm": true, "container": false, "gpu_in_vm": false, "gpu_in_container": false},
                "agent_version": "1.0.0",
                "agent_build": "abc1234",
                "engines": [],
                "disks": []
            },
            "workloads": [{
                "id": workload,
                "name": workload,
                "kind": "vm",
                "engine": "qemu",
                "cpu": 2,
                "ram_mb": 2048,
                "disk_gb": 20,
                "gpu_mode": "none",
                "state": state,
                "address": "10.0.0.5",
                "bundle_version": "1.0.0"
            }]
        }))
        .expect("hb json");
        self.state
            .machines
            .record_heartbeat(machine, &hb, Some("10.0.0.2"), TEST_NOW)
            .expect("heartbeat");
    }
}

// --- 1. Notifications & JobMaintenance ---

#[tokio::test]
async fn notifications_require_session() {
    let f = Fixture::new();
    let req = Request::builder()
        .method(Method::GET)
        .uri("/api/notifications")
        .header(header::HOST, HOST)
        .body(Body::empty())
        .unwrap();
    let (status, _) = f.send(req).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn notifications_list_and_mark_read() {
    let f = Fixture::new();
    let cmd = CommandRow {
        id: "cmd-1".into(),
        machine: "box1".into(),
        workload_id: Some("vm1".into()),
        r#type: "create".into(),
        state: "succeeded".into(),
        actor: "kurnia".into(),
        created_at: "2026-01-01T00:00:00Z".into(),
        finished_at: Some("2026-01-01T00:01:00Z".into()),
        step: None,
        step_at: None,
        params: Default::default(),
        result: None,
    };
    f.state.notifications.add(&cmd, TEST_NOW).expect("add notice");

    let (status, body) = f.send(f.req(Method::GET, "/api/notifications?page=1&page_size=10", None, false)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], 1);
    assert_eq!(body["unread_count"], 1);
    let id = body["notifications"][0]["id"].as_i64().unwrap();

    let (status, body) = f
        .send(f.req(Method::POST, "/api/notifications/read", Some(json!({"ids": [id]})), true))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["marked"], 1);
    assert_eq!(body["unread_count"], 0);
}

#[tokio::test]
async fn notifications_bad_query_and_missing_csrf_are_refused() {
    let f = Fixture::new();
    let (status, _) = f.send(f.req(Method::GET, "/api/notifications?bogus=1", None, false)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, _) = f
        .send(f.req(Method::POST, "/api/notifications/read", Some(json!({"all": true})), false))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn job_maintenance_prunes_old_finished_commands_and_notifications() {
    let f = Fixture::new();
    f.enroll_machine("m1", "10.0.0.20", true);
    let old_ts = TEST_NOW - 35 * 86_400;
    f.state
        .database
        .execute(
            "INSERT INTO commands (id, machine_id, type, state, actor, created_at, finished_at) VALUES (?, ?, ?, ?, ?, ?, ?)",
            &[
                SqlValue::text("cmd-old"),
                SqlValue::text("m1"),
                SqlValue::text("create"),
                SqlValue::text("succeeded"),
                SqlValue::text("kurnia"),
                SqlValue::Int(old_ts),
                SqlValue::Int(old_ts),
            ],
        )
        .expect("insert old cmd");
    let maint = JobMaintenance::new(
        f.state.database.clone(),
        f.state.notifications.clone(),
        f.state.clock.clone(),
    );
    maint.prune_once();
    let rows = f
        .state
        .database
        .query("SELECT id FROM commands WHERE id = 'cmd-old'", &[])
        .expect("query");
    assert!(rows.is_empty());
}

// --- 2. Origin routes ---

#[tokio::test]
async fn origin_route_returns_null_then_sealed_record() {
    let f = Fixture::new();
    let (status, body) = f
        .send(f.req(Method::GET, "/api/machines/box1/workloads/vm1/origin", None, false))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["origin"].is_null());

    let input = VmOriginInput::panel("kurnia", Some("127.0.0.1".into()));
    f.state.origins.record("box1", "vm1", &input, Some(TEST_NOW), false).expect("record origin");

    let (status, body) = f
        .send(f.req(Method::GET, "/api/machines/box1/workloads/vm1/origin", None, false))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["origin"]["kind"], "panel");
    assert_eq!(body["origin"]["actor"], "kurnia");
    assert_eq!(body["origin"]["intact"], true);
}

#[tokio::test]
async fn origin_route_rejects_invalid_ids() {
    let f = Fixture::new();
    let (status, _) = f
        .send(f.req(Method::GET, "/api/machines/bad!id/workloads/vm1/origin", None, false))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

// --- 3. Bundle routes, BundleAutoPin, stale_targets ---

#[tokio::test]
async fn bundles_overview_pin_rollback_and_autopin() {
    let f = Fixture::new();
    let bdir = std::path::PathBuf::from(f.state.config.bundle_directory.as_ref().unwrap());
    std::fs::write(bdir.join("metaservice-chat-1.0.0-noarch.tar.gz"), b"fake-tar-1").unwrap();

    let autopin = BundleAutoPin {
        bundles: f.state.bundles.clone(),
        audit: f.state.audit.clone(),
        clock: f.state.clock.clone(),
    };
    assert_eq!(autopin.run().unwrap(), Some("1.0.0".to_owned()));

    let (status, body) = f.send(f.req(Method::GET, "/api/bundles", None, false)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["pinned"], "1.0.0");

    // Rollback with no prior pin -> 409
    let (status, body) = f.send(f.req(Method::POST, "/api/bundles/rollback", None, true)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"]["code"], "nothing_to_roll_back_to");

    // Add 1.1.0, pin it, then roll back to 1.0.0
    std::fs::write(bdir.join("metaservice-chat-1.1.0-noarch.tar.gz"), b"fake-tar-2").unwrap();
    f.state.bundles.rescan(TEST_NOW).unwrap();
    let (status, body) = f
        .send(f.req(Method::POST, "/api/bundles/pin", Some(json!({"version": "1.1.0"})), true))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["pinned"], "1.1.0");

    let (status, body) = f.send(f.req(Method::POST, "/api/bundles/rollback", None, true)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["pinned"], "1.0.0");

    // Invalid semver -> 400; unknown version -> 404
    let (status, _) = f
        .send(f.req(Method::POST, "/api/bundles/pin", Some(json!({"version": "badver"})), true))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = f
        .send(f.req(Method::POST, "/api/bundles/pin", Some(json!({"version": "9.9.9"})), true))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn bundle_agent_download_and_chat_link() {
    let f = Fixture::new();
    let token = f.enroll_machine("box1", "10.0.0.9", true);
    let bdir = std::path::PathBuf::from(f.state.config.bundle_directory.as_ref().unwrap());
    std::fs::write(bdir.join("metaservice-chat-1.2.3-noarch.tar.gz"), b"tarball-bytes").unwrap();

    // Missing token -> 401
    let resp = agent_router(f.state.clone())
        .oneshot(Request::builder().uri("/v1/bundles/1.2.3/noarch").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // Valid token -> 200 with X-Bundle-Sha256
    let resp = agent_router(f.state.clone())
        .oneshot(
            Request::builder()
                .uri("/v1/bundles/1.2.3/noarch")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(resp.headers().contains_key("x-bundle-sha256"));

    // Chat link
    let sealed = f.state.secret_box.seal("my-secret-key").unwrap();
    f.state.chat_access.set("box1", &sealed, 8090, TEST_NOW).unwrap();
    let (status, body) = f.send(f.req(Method::GET, "/api/chat-link?machine=box1", None, false)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["url"], "http://10.0.0.9:8090/#k=my-secret-key");
}

#[test]
fn stale_targets_finds_outdated_host_and_running_workloads() {
    let f = Fixture::new();
    f.enroll_machine("box1", "10.0.0.9", true);
    f.add_vm_heartbeat("box1", "vm-run", "running");
    let summary = f.state.machines.get("box1", TEST_NOW).unwrap();
    let targets = stale_targets(&summary, "2.0.0");
    assert_eq!(targets, vec![None, Some("vm-run".to_owned())]);
}

// --- 4. Machine settings ---

#[tokio::test]
async fn machine_settings_patch_and_rename() {
    let f = Fixture::new();
    f.enroll_machine("box1", "10.0.0.10", true);
    let (status, body) = f
        .send(f.req(Method::PATCH, "/api/machines/box1/settings", Some(json!({"notes": "lab box"})), true))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["id"], "box1");

    let (status, _) = f
        .send(f.req(Method::PATCH, "/api/machines/missing/settings", Some(json!({"notes": "x"})), true))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

// --- 5. Machine leave ---

#[test]
fn leave_outcome_maps_every_helper_status() {
    assert!(leave::outcome(200, None, None).is_ok());
    assert_eq!(leave::outcome(409, Some("leave_failed"), Some("boom")).unwrap_err().code, "leave_failed");
    assert_eq!(leave::outcome(404, Some("not_joined"), None).unwrap_err().code, "not_joined");
    assert_eq!(leave::outcome(404, None, None).unwrap_err().code, "old_helper");
    assert_eq!(leave::outcome(500, None, None).unwrap_err().code, "unreachable");
}

#[tokio::test]
async fn leave_route_rejects_bad_password_and_unknown_machine() {
    let f = Fixture::new();
    let (status, _) = f
        .send(f.req(Method::POST, "/api/machines/box1/leave", Some(json!({"sudo_password": "a\nb"})), true))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, _) = f
        .send(f.req(Method::POST, "/api/machines/missing/leave", Some(json!({"sudo_password": "pw"})), true))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

// --- 6. Helper update ---

#[test]
fn helper_update_push_outcome_and_failure_codes() {
    assert_eq!(push_outcome(200, None, None).unwrap().result, "started");
    assert_eq!(push_outcome(409, Some("update_failed"), Some("nope")).unwrap_err().code, "update_failed");
    assert_eq!(push_outcome(404, Some("not_joined"), None).unwrap_err().code, "login_needed");
    assert_eq!(push_outcome(404, None, None).unwrap_err().code, "old_helper");
    assert_eq!(push_outcome(0, None, None).unwrap_err().code, "unreachable");
    assert_eq!(HelperUpdateFailure::Busy.audit_name(), "machine_busy");
    assert_eq!(HelperUpdateFailure::UpToDate.into_api().code, "up_to_date");
}

#[tokio::test]
async fn helper_update_route_unknown_and_rate_limit() {
    let f = Fixture::new();
    let (status, _) = f.send(f.req(Method::POST, "/api/machines/missing/update-helper", None, true)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    f.enroll_machine("box1", "10.0.0.11", true);
    let (s1, _) = f.send(f.req(Method::POST, "/api/machines/box1/update-helper", None, true)).await;
    let (s2, _) = f.send(f.req(Method::POST, "/api/machines/box1/update-helper", None, true)).await;
    let (s3, _) = f.send(f.req(Method::POST, "/api/machines/box1/update-helper", None, true)).await;
    assert_eq!(s1, StatusCode::CONFLICT);
    assert_eq!(s2, StatusCode::CONFLICT);
    assert_eq!(s3, StatusCode::TOO_MANY_REQUESTS);
}

// --- 7. SSH keys & identities ---

#[tokio::test]
async fn ssh_keys_crud_retry_and_identities() {
    let f = Fixture::new();
    f.enroll_machine("box1", "10.0.0.12", true);
    f.add_vm_heartbeat("box1", "vm1", "stopped");

    let (status, body) = f
        .send(f.req(Method::POST, "/api/machines/box1/workloads/vm1/ssh-keys", Some(json!({"public_key": TEST_ED25519})), true))
        .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(body["keys"].as_array().unwrap().len(), 1);
    let key_id = body["keys"][0]["id"].as_str().unwrap().to_owned();

    // Duplicate -> 409
    let (status, body) = f
        .send(f.req(Method::POST, "/api/machines/box1/workloads/vm1/ssh-keys", Some(json!({"public_key": TEST_ED25519})), true))
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"]["code"], "duplicate_key");

    // Retry on stopped VM -> 409 not_running
    let (status, body) = f
        .send(f.req(Method::POST, "/api/machines/box1/workloads/vm1/ssh-keys/retry", None, true))
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"]["code"], "not_running");

    // Delete key -> 200
    let (status, body) = f
        .send(f.req(Method::DELETE, &format!("/api/machines/box1/workloads/vm1/ssh-keys/{key_id}"), None, true))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["keys"].as_array().unwrap().len(), 0);

    // Offline machine identities -> 502
    f.enroll_machine("offbox", "10.0.0.13", false);
    let (status, body) = f.send(f.req(Method::GET, "/api/machines/offbox/ssh-identities", None, false)).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(body["error"]["code"], "machine_unreachable");

    // passthrough_json unit checks
    assert!(passthrough_json(b"not-json".to_vec()).is_err());
    assert!(passthrough_json(br#"{"identities":[]}"#.to_vec()).is_ok());
}

// --- 8. Join-share routes ---

#[tokio::test]
async fn join_share_unconfigured_status_and_refusals() {
    let f = Fixture::new();
    let (status, body) = f.send(f.req(Method::GET, "/api/join-share/status", None, false)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["configured"], false);
    assert_eq!(body["reachable"], false);

    let (status, body) = f.send(f.req(Method::GET, "/api/join-share/peers", None, false)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], "not_configured");

    let (status, _) = f
        .send(f.req(Method::POST, "/api/join-share/links", Some(json!({})), false))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

// --- 9. Images routes ---

#[tokio::test]
async fn images_catalog_and_offline_machine_images() {
    let f = Fixture::new();
    let (status, body) = f.send(f.req(Method::GET, "/api/images", None, false)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!body["images"].as_array().unwrap().is_empty());

    let (status, _) = f.send(f.req(Method::GET, "/api/machines/missing/images", None, false)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    f.enroll_machine("offbox", "10.0.0.14", false);
    let (status, body) = f.send(f.req(Method::GET, "/api/machines/offbox/images", None, false)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["images"].is_array());
}
