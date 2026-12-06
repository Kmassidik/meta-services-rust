//! Phase 3 Part A tests: Workloads, External Services, Apps, GPU Check, and Terminal Relay.

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use http_body_util::BodyExt;
use metaservice_root::apps::AppView;
use metaservice_root::config::RootConfig;
use metaservice_root::external_services::is_valid_external_id;
use metaservice_root::http::CSRF_HEADER;
use metaservice_root::server::operator_router;
use metaservice_root::setup_gate::SetupGate;
use metaservice_root::state::{AppState, Services};
use metaservice_root::terminal::bridge::TerminalBridge;
use metaservice_root::terminal::frames::{
    CloseReason, HelperRefusal, TerminalFrames, TerminalSupport, INTERNAL_CLOSE_CODE,
    MAX_INPUT_BYTES, NORMAL_CLOSE_CODE, POLICY_CLOSE_CODE,
};
use metaservice_root::terminal::sessions::{
    ConsoleRefusal, TerminalSessions, IDLE_TIMEOUT_SECONDS, MAX_DURATION_SECONDS,
};
use metaservice_root::terminal::tickets::{ConsoleKey, TerminalTickets, TICKET_LIFETIME_SECONDS};
use ms_core::{Clock, SecretBox, Tokens};
use root_store::{
    AppPhase, AppRecord, AppStateStore, Capabilities, Database, HeartbeatRequest, Migrations,
    SecurityDatabase, WorkloadReport,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use tokio::net::TcpListener;
use tower::ServiceExt;

const BASE_URL: &str = "http://panel.local";
const HOST: &str = "panel.local";

struct FakeClock(AtomicI64);
impl FakeClock {
    fn new(now: i64) -> Arc<Self> {
        Arc::new(Self(AtomicI64::new(now)))
    }
    fn advance(&self, secs: i64) {
        self.0.fetch_add(secs, Ordering::SeqCst);
    }
}
impl Clock for FakeClock {
    fn now_f64(&self) -> f64 {
        self.0.load(Ordering::SeqCst) as f64
    }
}

struct Harness {
    state: AppState,
    clock: Arc<FakeClock>,
    cookie: String,
    csrf: String,
    _dir: tempfile::TempDir,
}

impl Harness {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = Database::open(&dir.path().join("root.sqlite3")).expect("db");
        Migrations::migrate(&db).expect("migrate");
        let sec = SecurityDatabase::open(&dir.path().join("security.sqlite3")).expect("sec");
        let box_ = SecretBox::load_or_create(&dir.path().join("secret.key")).expect("key");
        let clock = FakeClock::new(1_700_000_000);
        let mut config = RootConfig::new(dir.path().join("root.sqlite3").to_string_lossy());
        config.public_base_url = BASE_URL.to_owned();
        let gate = SetupGate::prepare(None, true, &config.env_file).expect("gate");
        let state = Arc::new(Services::new(config, db, sec, box_, clock.clone(), gate));
        let (token, csrf) = state.sessions.create("admin", clock.now_secs()).expect("session");
        let cookie = format!("{}={token}", state.config.session_cookie_name());
        Self { state, clock, cookie, csrf, _dir: dir }
    }

    fn enroll_machine(&self, id: &str, port: u16, os: &str, caps: Capabilities, workloads: Vec<WorkloadReport>) {
        let now = self.clock.now_secs();
        let sealed = self.state.secret_box.seal("cmd-secret").expect("seal");
        self.state
            .machines
            .enroll(id, &Tokens::sha256_hex("machine-tok"), &sealed, Some("127.0.0.1"), now)
            .expect("enroll");
        let beat: HeartbeatRequest = serde_json::from_value(json!({
            "facts": {
                "os": os,
                "arch": "arm64",
                "cpu_cores": 8,
                "ram_total_mb": 16384,
                "free_ram_mb": 12000,
                "disk_total_gb": 500,
                "free_disk_gb": 300,
                "gpu": [],
                "capabilities": caps
            },
            "workloads": workloads,
            "agent_port": port
        }))
        .expect("beat json");
        self.state.machines.record_heartbeat(id, &beat, Some("127.0.0.1"), now).expect("beat");
    }

    async fn req(&self, method: Method, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
        let mut builder = Request::builder()
            .method(method.clone())
            .uri(uri)
            .header(header::HOST, HOST)
            .header(header::COOKIE, &self.cookie);
        if method != Method::GET {
            builder = builder
                .header(header::ORIGIN, BASE_URL)
                .header(CSRF_HEADER, &self.csrf)
                .header(header::CONTENT_TYPE, "application/json");
        }
        let req_body = match body {
            Some(v) => Body::from(v.to_string()),
            None => Body::empty(),
        };
        let req = builder.body(req_body).expect("req");
        let resp = operator_router(self.state.clone()).oneshot(req).await.expect("resp");
        let status = resp.status();
        let bytes = resp.into_body().collect().await.expect("body").to_bytes();
        let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, json)
    }
}

fn default_caps() -> Capabilities {
    Capabilities {
        vm: true,
        container: true,
        gpu_in_vm: false,
        gpu_in_container: true,
        gpu_memory_limit: true,
        cpu_models: vec!["host".to_owned()],
        cpu_topology: true,
        cpu_flags: Vec::new(),
        cpu_limit: true,
        terminal: true,
        sandbox: false,
        security: false,
    }
}

fn vm_report(id: &str, kind: &str, state: &str, gpu_mode: &str) -> WorkloadReport {
    serde_json::from_value(json!({
        "id": id,
        "name": id,
        "kind": kind,
        "state": state,
        "cpu": 2,
        "ram_mb": 2048,
        "disk_gb": 20,
        "gpu_mode": gpu_mode
    }))
    .expect("vm report")
}

async fn spawn_mock_helper(router: Router) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("addr").port();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    port
}

// --- Terminal Tickets ---

#[test]
fn ticket_issue_and_redeem_once() {
    let tickets = TerminalTickets::new();
    let key = ConsoleKey::new("m1", "vm1");
    tickets.issue("tok-1", "admin", key.clone(), 100);
    assert_eq!(tickets.redeem("tok-1", "admin", 110), Some(key));
    assert_eq!(tickets.redeem("tok-1", "admin", 111), None);
}

#[test]
fn ticket_burned_on_wrong_operator() {
    let tickets = TerminalTickets::new();
    tickets.issue("tok-2", "admin", ConsoleKey::new("m1", "vm1"), 100);
    assert_eq!(tickets.redeem("tok-2", "other", 105), None);
    assert_eq!(tickets.redeem("tok-2", "admin", 106), None);
}

#[test]
fn ticket_expires_after_lifetime() {
    let tickets = TerminalTickets::new();
    tickets.issue("tok-3", "admin", ConsoleKey::new("m1", "vm1"), 100);
    assert_eq!(tickets.redeem("tok-3", "admin", 100 + TICKET_LIFETIME_SECONDS), None);
}

// --- Terminal Sessions ---

#[test]
fn sessions_enforce_per_vm_and_total_limits() {
    let sessions = TerminalSessions::new();
    for i in 1..=4 {
        assert_eq!(sessions.reserve(ConsoleKey::new("m1", format!("vm{i}")), 100), Ok(()));
    }
    assert_eq!(sessions.reserve(ConsoleKey::new("m1", "vm1"), 101), Err(ConsoleRefusal::AlreadyOpen));
    assert_eq!(sessions.reserve(ConsoleKey::new("m1", "vm5"), 101), Err(ConsoleRefusal::TooMany));
}

#[test]
fn sessions_idle_and_max_duration_and_close() {
    let sessions = TerminalSessions::new();
    let key = ConsoleKey::new("m1", "vm1");
    sessions.reserve(key.clone(), 100).unwrap();
    assert!(sessions.open(&key, 105));
    assert_eq!(sessions.end_reason(&key, 105 + IDLE_TIMEOUT_SECONDS - 1), None);
    assert_eq!(sessions.end_reason(&key, 105 + IDLE_TIMEOUT_SECONDS), Some(CloseReason::IDLE));
    sessions.touch(&key, 105 + MAX_DURATION_SECONDS - 10);
    assert_eq!(sessions.end_reason(&key, 105 + MAX_DURATION_SECONDS), Some(CloseReason::TOO_LONG));
    assert_eq!(sessions.close(&key, 205), 100);
}

#[test]
fn sessions_external_end_reasons() {
    let sessions = TerminalSessions::new();
    let key = ConsoleKey::new("m1", "vm1");
    sessions.reserve(key.clone(), 100).unwrap();
    assert!(sessions.open(&key, 101));
    sessions.request_end(&key, CloseReason::VM_STOPPED);
    assert_eq!(sessions.end_reason(&key, 102), Some(CloseReason::VM_STOPPED));
    sessions.request_end_machine("m1", CloseReason::MACHINE_REMOVED);
    assert_eq!(sessions.end_reason(&key, 103), Some(CloseReason::MACHINE_REMOVED));
}

// --- Terminal Frames, Refusals, Support, Paths ---

#[test]
fn frames_check_binary_size() {
    assert_eq!(TerminalFrames::check_input(MAX_INPUT_BYTES), None);
    assert_eq!(TerminalFrames::check_input(MAX_INPUT_BYTES + 1), Some(CloseReason::BAD_FRAME));
    assert_eq!(CloseReason::BAD_FRAME.code, POLICY_CLOSE_CODE);
}

#[test]
fn frames_check_resize_json() {
    assert_eq!(TerminalFrames::check_resize(r#"{"resize":[80,24]}"#), None);
    assert_eq!(TerminalFrames::check_resize(r#"{"resize":[500,300]}"#), None);
    assert_eq!(TerminalFrames::check_resize(r#"{"resize":[0,24]}"#), Some(CloseReason::BAD_FRAME));
    assert_eq!(TerminalFrames::check_resize(r#"{"resize":[501,24]}"#), Some(CloseReason::BAD_FRAME));
    assert_eq!(TerminalFrames::check_resize(r#"{"resize":[80,301]}"#), Some(CloseReason::BAD_FRAME));
    assert_eq!(TerminalFrames::check_resize(r#"{"resize":[80,24],"x":1}"#), Some(CloseReason::BAD_FRAME));
    let long = format!(r#"{{"resize":[80,24]}}{}"#, " ".repeat(64));
    assert_eq!(TerminalFrames::check_resize(&long), Some(CloseReason::BAD_FRAME));
}

#[test]
fn helper_refusal_maps_codes() {
    let stopped = HelperRefusal::reason(Some("not_running"));
    assert_eq!(stopped.code, NORMAL_CLOSE_CODE);
    assert_eq!(HelperRefusal::reason(Some("console_open")).code, INTERNAL_CLOSE_CODE);
    assert_eq!(HelperRefusal::reason(Some("no_agent")).code, INTERNAL_CLOSE_CODE);
    assert_eq!(HelperRefusal::reason(Some("other")), CloseReason::VM_UNAVAILABLE);
}

#[test]
fn terminal_support_rules() {
    let mut caps = default_caps();
    assert!(TerminalSupport::is_supported("linux", Some(&caps)));
    caps.terminal = false;
    assert!(!TerminalSupport::is_supported("linux", Some(&caps)));
    assert!(TerminalSupport::is_supported("macos", Some(&caps)));
}

#[test]
fn bridge_helper_paths() {
    assert_eq!(TerminalBridge::helper_path(&ConsoleKey::new("m1", "host")), "/v1/host-terminal");
    assert_eq!(TerminalBridge::helper_path(&ConsoleKey::new("m1", "vm-9")), "/v1/workloads/vm-9/terminal");
}

// --- External Service ID validation ---

#[test]
fn external_service_id_validation() {
    assert!(is_valid_external_id("docker:web-1", None));
    assert!(is_valid_external_id("incus:box.1_a:2", Some("incus")));
    assert!(is_valid_external_id("apple:vm1", Some("apple")));
    assert!(!is_valid_external_id("k8s:pod1", None));
    assert!(!is_valid_external_id("docker:", None));
    assert!(!is_valid_external_id("docker:-bad", None));
    assert!(!is_valid_external_id("docker:a/b", None));
}

// --- Apps 30m timeout projection ---

#[test]
fn app_view_projects_30m_timeout() {
    let record = AppRecord {
        app: "openclaw".to_owned(),
        phase: AppPhase::Installing,
        message: None,
        version: None,
        installer_sha256: None,
        log_tail: Vec::new(),
        started_at: Some(1_000),
        updated_at: 1_000,
    };
    let still = AppView::from_record(&record, 1_000 + 1799);
    assert_eq!(still.state, "installing");
    let timed_out = AppView::from_record(&record, 1_000 + 1800);
    assert_eq!(timed_out.state, "failed");
    assert!(timed_out.message.is_some());
}

// --- Router Integration Tests ---

#[tokio::test]
async fn terminal_ticket_route_supports_host_and_checks_vm_state() {
    let h = Harness::new();
    h.enroll_machine(
        "m1",
        9999,
        "linux",
        default_caps(),
        vec![vm_report("vm-1", "vm", "stopped", "none")],
    );
    let (status, body) = h.req(Method::POST, "/api/machines/m1/workloads/host/terminal", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["expires_in"], TICKET_LIFETIME_SECONDS);
    assert!(body["ticket"].as_str().is_some_and(|s| !s.is_empty()));

    let (status2, body2) = h.req(Method::POST, "/api/machines/m1/workloads/vm-1/terminal", None).await;
    assert_eq!(status2, StatusCode::CONFLICT);
    assert_eq!(body2["error"]["code"], "not_running");
}

#[tokio::test]
async fn external_services_list_and_percent_decoded_start() {
    let helper = Router::new()
        .route(
            "/v1/external-services",
            get(|| async {
                Json(json!({
                    "services": [{
                        "id": "docker:web-1",
                        "name": "web-1",
                        "runtime": "docker",
                        "kind": "container",
                        "state": "stopped"
                    }],
                    "warnings": []
                }))
            }),
        )
        .route(
            "/v1/external-services/docker:web-1/start",
            post(|| async { (StatusCode::ACCEPTED, Json(json!({ "ok": true }))) }),
        );
    let port = spawn_mock_helper(helper).await;
    let h = Harness::new();
    h.enroll_machine("m1", port, "linux", default_caps(), Vec::new());

    let (st, list) = h.req(Method::GET, "/api/machines/m1/external-services", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list["services"][0]["id"], "docker:web-1");

    let (st2, act) = h
        .req(Method::POST, "/api/machines/m1/external-services/docker%3Aweb-1/start", None)
        .await;
    assert_eq!(st2, StatusCode::ACCEPTED);
    assert_eq!(act["command"]["type"], "start");
    assert_eq!(act["command"]["state"], "running");
}

#[tokio::test]
async fn apps_routes_show_and_retry_guards() {
    let h = Harness::new();
    h.enroll_machine(
        "m1",
        9999,
        "linux",
        default_caps(),
        vec![vm_report("vm-1", "vm", "stopped", "none")],
    );
    let (st, view) = h.req(Method::GET, "/api/machines/m1/workloads/vm-1/app", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(view["state"], "none");

    let (st2, err) = h.req(Method::POST, "/api/machines/m1/workloads/vm-1/app/retry", None).await;
    assert_eq!(st2, StatusCode::CONFLICT);
    assert_eq!(err["error"]["code"], "no_app");

    let store = AppStateStore::new(h.state.database.clone());
    store.record_intent("openclaw", "vm-1", "m1", h.clock.now_secs()).unwrap();
    let (st3, err3) = h.req(Method::POST, "/api/machines/m1/workloads/vm-1/app/retry", None).await;
    assert_eq!(st3, StatusCode::CONFLICT);
    assert_eq!(err3["error"]["code"], "not_running");
}

#[tokio::test]
async fn workload_create_accepts_and_commands_list_and_show() {
    let helper = Router::new().route(
        "/v1/workloads",
        post(|| async { (StatusCode::ACCEPTED, Json(json!({ "accepted": true }))) }),
    );
    let port = spawn_mock_helper(helper).await;
    let h = Harness::new();
    h.enroll_machine("m1", port, "linux", default_caps(), Vec::new());

    let (st, body) = h
        .req(
            Method::POST,
            "/api/workloads",
            Some(json!({
                "name": "box-1",
                "kind": "vm",
                "cpu": 2,
                "ram_mb": 2048,
                "disk_gb": 20,
                "gpu_mode": "none",
                "bundle": "blank",
                "machine": "m1"
            })),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED);
    let cmd_id = body["command"]["id"].as_str().expect("cmd id").to_owned();
    assert_eq!(body["command"]["state"], "running");

    let (st_list, list) = h.req(Method::GET, "/api/commands?limit=5", None).await;
    assert_eq!(st_list, StatusCode::OK);
    assert_eq!(list["commands"][0]["id"], cmd_id);

    let (st_show, show) = h.req(Method::GET, &format!("/api/commands/{cmd_id}"), None).await;
    assert_eq!(st_show, StatusCode::OK);
    assert_eq!(show["command"]["id"], cmd_id);
}

#[tokio::test]
async fn workload_create_forwards_helper_409_placement_refusal() {
    let helper = Router::new().route(
        "/v1/workloads",
        post(|| async {
            (
                StatusCode::CONFLICT,
                Json(json!({
                    "error": {
                        "code": "not_enough_ram",
                        "message": "need 4096 MB",
                        "resource": "ram_mb",
                        "needed": 4096,
                        "free": 1024
                    }
                })),
            )
        }),
    );
    let port = spawn_mock_helper(helper).await;
    let h = Harness::new();
    h.enroll_machine("m1", port, "linux", default_caps(), Vec::new());

    let (st, body) = h
        .req(
            Method::POST,
            "/api/workloads",
            Some(json!({
                "name": "box-2",
                "kind": "vm",
                "cpu": 2,
                "ram_mb": 4096,
                "disk_gb": 20,
                "gpu_mode": "none",
                "bundle": "blank",
                "machine": "m1"
            })),
        )
        .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(body["error"]["code"], "not_enough_ram");
    assert_eq!(body["error"]["resource"], "ram_mb");
    assert_eq!(body["error"]["needed"], 4096);
    assert_eq!(body["error"]["free"], 1024);
}

#[tokio::test]
async fn workload_delete_requires_confirm_and_coalesces_active_delete() {
    let helper = Router::new().route(
        "/v1/workloads/vm-1",
        axum::routing::delete(|| async { (StatusCode::ACCEPTED, Json(json!({ "ok": true }))) }),
    );
    let port = spawn_mock_helper(helper).await;
    let h = Harness::new();
    h.enroll_machine("m1", port, "linux", default_caps(), vec![vm_report("vm-1", "vm", "running", "none")]);

    let (st_bad, _) = h.req(Method::POST, "/api/machines/m1/workloads/vm-1/delete", Some(json!({}))).await;
    assert_eq!(st_bad, StatusCode::BAD_REQUEST);

    let (st1, _) = h
        .req(Method::POST, "/api/machines/m1/workloads/vm-1/delete", Some(json!({ "confirm": true })))
        .await;
    assert_eq!(st1, StatusCode::ACCEPTED);

    let (st2, body2) = h
        .req(Method::POST, "/api/machines/m1/workloads/vm-1/delete", Some(json!({ "confirm": true })))
        .await;
    assert_eq!(st2, StatusCode::CONFLICT);
    assert_eq!(body2["error"]["code"], "already_deleting");
}

#[tokio::test]
async fn gpu_check_returns_not_given_and_throttles_container_checks() {
    let helper = Router::new().route(
        "/v1/workloads/ct-1/gpu-check",
        post(|| async {
            Json(json!({
                "gpu_visible": true,
                "how": "nvidia-smi",
                "detail": "NVIDIA RTX 5090",
                "note": "GPU visible"
            }))
        }),
    );
    let port = spawn_mock_helper(helper).await;
    let h = Harness::new();
    h.enroll_machine(
        "m1",
        port,
        "linux",
        default_caps(),
        vec![
            vm_report("vm-1", "vm", "running", "none"),
            vm_report("ct-1", "container", "running", "container"),
        ],
    );

    let (st_vm, vm_body) = h.req(Method::GET, "/api/machines/m1/workloads/vm-1/gpu-check", None).await;
    assert_eq!(st_vm, StatusCode::OK);
    assert_eq!(vm_body["gpu_visible"], false);
    assert_eq!(vm_body["how"], "none");

    let (st_ct1, ct_body) = h.req(Method::GET, "/api/machines/m1/workloads/ct-1/gpu-check", None).await;
    assert_eq!(st_ct1, StatusCode::OK);
    assert_eq!(ct_body["gpu_visible"], true);

    let (st_ct2, _) = h.req(Method::POST, "/api/machines/m1/workloads/ct-1/gpu-check", None).await;
    assert_eq!(st_ct2, StatusCode::TOO_MANY_REQUESTS);

    h.clock.advance(6);
    let (st_ct3, _) = h.req(Method::GET, "/api/machines/m1/workloads/ct-1/gpu-check", None).await;
    assert_eq!(st_ct3, StatusCode::OK);
}

#[tokio::test]
async fn workload_start_and_stop_routes() {
    let helper = Router::new()
        .route("/v1/workloads/vm-1/start", post(|| async { (StatusCode::ACCEPTED, Json(json!({}))) }))
        .route("/v1/workloads/vm-1/stop", post(|| async { (StatusCode::ACCEPTED, Json(json!({}))) }));
    let port = spawn_mock_helper(helper).await;
    let h = Harness::new();
    h.enroll_machine("m1", port, "linux", default_caps(), vec![vm_report("vm-1", "vm", "running", "none")]);

    let (st1, b1) = h.req(Method::POST, "/api/machines/m1/workloads/vm-1/start", None).await;
    assert_eq!(st1, StatusCode::ACCEPTED);
    assert_eq!(b1["command"]["type"], "start");

    let (st2, b2) = h.req(Method::POST, "/api/machines/m1/workloads/vm-1/stop", None).await;
    assert_eq!(st2, StatusCode::ACCEPTED);
    assert_eq!(b2["command"]["type"], "stop");
}

#[test]
fn external_services_owns_filter() {
    let mut params = HashMap::new();
    params.insert("external_id".to_owned(), "docker:web-1".to_owned());
    let row = root_store::CommandRow {
        id: "rc-1".to_owned(),
        machine: "m1".to_owned(),
        workload_id: None,
        r#type: "restart".to_owned(),
        state: "running".to_owned(),
        params,
        result: None,
        actor: "admin".to_owned(),
        created_at: "2026-01-01T00:00:00Z".to_owned(),
        finished_at: None,
        step: None,
        step_at: None,
    };
    assert!(metaservice_root::external_services::ExternalServicesService::owns(&row));
}

#[tokio::test]
async fn terminal_connect_refuses_bad_origin_without_burning_ticket() {
    let h = Harness::new();
    h.enroll_machine("m1", 9999, "linux", default_caps(), Vec::new());
    let (st, body) = h.req(Method::POST, "/api/machines/m1/workloads/host/terminal", None).await;
    assert_eq!(st, StatusCode::OK);
    let ticket = body["ticket"].as_str().expect("ticket");

    // Wrong origin on upgrade attempt -> 403 and ticket still valid
    let bad_req = Request::builder()
        .method(Method::GET)
        .uri(format!("/api/terminal/{ticket}"))
        .header(header::HOST, HOST)
        .header(header::COOKIE, &h.cookie)
        .header(header::ORIGIN, "http://evil.example")
        .header(header::CONNECTION, "upgrade")
        .header(header::UPGRADE, "websocket")
        .header(header::SEC_WEBSOCKET_VERSION, "13")
        .header(header::SEC_WEBSOCKET_KEY, "dGhlIHNhbXBsZSBub25jZQ==")
        .body(Body::empty())
        .expect("req");
    let resp = operator_router(h.state.clone()).oneshot(bad_req).await.expect("resp");
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    assert!(h.state.terminal.redeem(ticket, "admin").is_some());
}

#[tokio::test]
async fn apps_retry_succeeds_for_running_vm() {
    let helper = Router::new().route(
        "/v1/workloads/vm-1/app",
        axum::routing::put(|| async {
            Json(json!({ "app": "openclaw", "installed": true, "version": "1.2.3", "changed": true }))
        }),
    );
    let port = spawn_mock_helper(helper).await;
    let h = Harness::new();
    h.enroll_machine("m1", port, "linux", default_caps(), vec![vm_report("vm-1", "vm", "running", "none")]);
    let store = AppStateStore::new(h.state.database.clone());
    store.record_intent("openclaw", "vm-1", "m1", h.clock.now_secs()).unwrap();

    let (st, view) = h.req(Method::POST, "/api/machines/m1/workloads/vm-1/app/retry", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(view["app"], "openclaw");
    assert_eq!(view["state"], "installing");
}

#[tokio::test]
async fn commands_show_returns_404_for_missing_id() {
    let h = Harness::new();
    let (st, _) = h.req(Method::GET, "/api/commands/rc-doesnotexist", None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn external_services_stop_and_restart_routes() {
    let helper = Router::new()
        .route(
            "/v1/external-services",
            get(|| async {
                Json(json!({
                    "services": [{
                        "id": "docker:web-1",
                        "name": "web-1",
                        "runtime": "docker",
                        "kind": "container",
                        "state": "running"
                    }],
                    "warnings": []
                }))
            }),
        )
        .route("/v1/external-services/docker:web-1/stop", post(|| async { (StatusCode::ACCEPTED, Json(json!({}))) }))
        .route("/v1/external-services/docker:web-1/restart", post(|| async { (StatusCode::ACCEPTED, Json(json!({}))) }));
    let port = spawn_mock_helper(helper).await;
    let h = Harness::new();
    h.enroll_machine("m1", port, "linux", default_caps(), Vec::new());

    let (st1, b1) = h.req(Method::POST, "/api/machines/m1/external-services/docker%3Aweb-1/stop", None).await;
    assert_eq!(st1, StatusCode::ACCEPTED);
    assert_eq!(b1["command"]["type"], "stop");

    let (st2, b2) = h.req(Method::POST, "/api/machines/m1/external-services/docker%3Aweb-1/restart", None).await;
    assert_eq!(st2, StatusCode::ACCEPTED);
    assert_eq!(b2["command"]["type"], "restart");
}
