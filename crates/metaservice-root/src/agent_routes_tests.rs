use super::*;
use axum::http::Request;
use ms_core::ManualClock;
use root_store::db::{Database, Migrations};
use root_store::AuditStore;
use std::sync::atomic::{AtomicUsize, Ordering};
use tower::ServiceExt;

const NOW: i64 = 1_800_000_000;
const REMOTE: &str = "10.0.0.7:5000";

#[derive(Default)]
struct Counting {
    keys: AtomicUsize,
    apps: AtomicUsize,
}
impl HeartbeatHooks for Counting {
    fn apply_pending_ssh_keys(&self, _: &str) {
        self.keys.fetch_add(1, Ordering::SeqCst);
    }
    fn start_pending_apps(&self, _: &str) {
        self.apps.fetch_add(1, Ordering::SeqCst);
    }
}

struct Fixture {
    svc: Arc<AgentService>,
    hooks: Arc<Counting>,
    _dir: tempfile::TempDir,
}

fn fixture() -> Fixture {
    let db = Database::open_in_memory().expect("db");
    Migrations::migrate(&db).expect("migrate");
    let dir = tempfile::tempdir().expect("dir");
    let clock: Arc<dyn Clock> = Arc::new(ManualClock::from_secs(NOW));
    let hooks = Arc::new(Counting::default());
    let build = dir.path().join("helper");
    std::fs::write(&build, b"binary-bytes").expect("build");
    let svc = Arc::new(AgentService {
        machines: MachineStore::new(db.clone()),
        enrollments: EnrollmentStore::new(db.clone()),
        audit: AuditStore::new(db.clone()),
        remote_machines: RemoteMachineStore::new(db),
        secrets: Arc::new(SecretBox::load_or_create(&dir.path().join("k.key")).expect("box")),
        throttle: Throttle::with_clock(clock.clone()),
        clock,
        hooks: hooks.clone(),
        helper_build: build,
    });
    Fixture { svc, hooks, _dir: dir }
}

async fn send(svc: &Arc<AgentService>, method: &str, uri: &str, from: &str, token: Option<&str>, body: &str) -> Response {
    let mut req = Request::builder().method(method).uri(uri);
    if let Some(t) = token {
        req = req.header("authorization", format!("Bearer {t}"));
    }
    let mut request = req.body(Body::from(body.to_owned())).expect("request");
    let addr: SocketAddr = from.parse().expect("addr");
    request.extensions_mut().insert(ConnectInfo(addr));
    agent_router().with_state(svc.clone()).oneshot(request).await.expect("response")
}

async fn json_of(response: Response) -> serde_json::Value {
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.expect("bytes");
    serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null)
}

fn heartbeat_body(port: i64) -> String {
    json!({"agent_port": port,
        "facts": {"os": "macos", "arch": "arm64", "cpu_cores": 4, "ram_total_mb": 1, "disk_total_gb": 1,
                  "free_ram_mb": 1, "free_disk_gb": 1, "gpu": [],
                  "capabilities": {"vm": true, "container": false, "gpu_in_vm": false, "gpu_in_container": false}},
        "workloads": []})
    .to_string()
}

async fn enrolled(f: &Fixture, name: &str) -> serde_json::Value {
    let (token, _) = f.svc.enrollments.create(name, None, NOW).expect("create");
    let body = json!({"enrollment_token": token, "name": name}).to_string();
    json_of(send(&f.svc, "POST", "/v1/agents/enroll", REMOTE, None, &body).await).await
}

#[tokio::test]
async fn enroll_issues_tokens_and_heartbeat_seconds() {
    let f = fixture();
    let reply = enrolled(&f, "mac1").await;
    assert_eq!(reply["heartbeat_seconds"], 15);
    assert!(reply["machine_token"].as_str().is_some() && reply["command_token"].as_str().is_some());
}

#[tokio::test]
async fn enroll_token_works_once() {
    let f = fixture();
    let (token, _) = f.svc.enrollments.create("mac1", None, NOW).expect("create");
    let body = json!({"enrollment_token": token, "name": "mac1"}).to_string();
    let first = send(&f.svc, "POST", "/v1/agents/enroll", REMOTE, None, &body).await.status();
    let second = send(&f.svc, "POST", "/v1/agents/enroll", REMOTE, None, &body).await.status();
    assert_eq!((first, second), (StatusCode::OK, StatusCode::UNAUTHORIZED));
}

#[tokio::test]
async fn refused_enrollment_is_audited() {
    let f = fixture();
    let body = json!({"enrollment_token": "x".repeat(20), "name": "ghost"}).to_string();
    send(&f.svc, "POST", "/v1/agents/enroll", REMOTE, None, &body).await;
    let entries = f.svc.audit.list(10, None).expect("audit");
    assert_eq!(entries[0].action, "machine.enroll_refused");
}

#[tokio::test]
async fn enroll_rejects_unknown_fields() {
    let f = fixture();
    let body = json!({"enrollment_token": "x".repeat(20), "name": "a", "extra": 1}).to_string();
    let status = send(&f.svc, "POST", "/v1/agents/enroll", REMOTE, None, &body).await.status();
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn enroll_is_rate_limited() {
    let f = fixture();
    let body = json!({"enrollment_token": "x".repeat(20), "name": "a"}).to_string();
    let mut last = StatusCode::OK;
    for _ in 0..=ENROLL_PER_MINUTE {
        last = send(&f.svc, "POST", "/v1/agents/enroll", REMOTE, None, &body).await.status();
    }
    assert_eq!(last, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn enroll_pinned_to_other_ip_is_refused() {
    let f = fixture();
    let (token, _) = f.svc.enrollments.create("mac1", Some("10.0.0.99"), NOW).expect("create");
    let body = json!({"enrollment_token": token, "name": "mac1"}).to_string();
    let status = send(&f.svc, "POST", "/v1/agents/enroll", REMOTE, None, &body).await.status();
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn heartbeat_requires_bearer() {
    let f = fixture();
    let status = send(&f.svc, "POST", "/v1/agents/heartbeat", REMOTE, None, &heartbeat_body(9101)).await.status();
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn heartbeat_with_wrong_token_is_refused() {
    let f = fixture();
    let status = send(&f.svc, "POST", "/v1/agents/heartbeat", REMOTE, Some("nope"), &heartbeat_body(9101)).await.status();
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn heartbeat_records_facts_and_runs_hooks() {
    let f = fixture();
    let token = enrolled(&f, "mac1").await["machine_token"].as_str().expect("token").to_owned();
    let status = send(&f.svc, "POST", "/v1/agents/heartbeat", REMOTE, Some(&token), &heartbeat_body(9101)).await.status();
    let machine = f.svc.machines.get("mac1", NOW).expect("machine");
    assert_eq!((status, f.hooks.keys.load(Ordering::SeqCst), f.hooks.apps.load(Ordering::SeqCst)), (StatusCode::NO_CONTENT, 1, 1));
    assert_eq!(machine.os.as_deref(), Some("macos"));
}

#[tokio::test]
async fn heartbeat_rejects_malformed_body() {
    let f = fixture();
    let token = enrolled(&f, "mac1").await["machine_token"].as_str().expect("token").to_owned();
    let status = send(&f.svc, "POST", "/v1/agents/heartbeat", REMOTE, Some(&token), "[]").await.status();
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn heartbeat_updates_ip_from_peer() {
    let f = fixture();
    let token = enrolled(&f, "mac1").await["machine_token"].as_str().expect("token").to_owned();
    send(&f.svc, "POST", "/v1/agents/heartbeat", "10.0.0.8:1", Some(&token), &heartbeat_body(9101)).await;
    assert_eq!(f.svc.machines.endpoint("mac1").expect("ep").expect("some").ip, "10.0.0.8");
}

#[tokio::test]
async fn loopback_heartbeat_of_unknown_remote_still_records_ip() {
    let f = fixture();
    let token = enrolled(&f, "mac1").await["machine_token"].as_str().expect("token").to_owned();
    send(&f.svc, "POST", "/v1/agents/heartbeat", "127.0.0.1:1", Some(&token), &heartbeat_body(9101)).await;
    assert_eq!(f.svc.machines.endpoint("mac1").expect("ep").expect("some").ip, "127.0.0.1");
}

#[tokio::test]
async fn loopback_heartbeat_of_ssh_machine_keeps_tunnel_ip() {
    let f = fixture();
    let token = enrolled(&f, "mac1").await["machine_token"].as_str().expect("token").to_owned();
    let record = root_store::RemoteMachine {
        machine: "mac1".into(), host: "h".into(), ssh_port: 22, ssh_user: "u".into(), fingerprint: "f".into(),
        level: "user".into(), box_dir: "/b".into(), ssh_directory: "/s".into(), agent_port: 9101, engine: "e".into(),
        key_name: None, key_file: None, key_marker: None, key_file_created: false, ssh_dir_created: false,
    };
    f.svc.remote_machines.save(&record, NOW).expect("save");
    send(&f.svc, "POST", "/v1/agents/heartbeat", "127.0.0.1:1", Some(&token), &heartbeat_body(9101)).await;
    assert_eq!(f.svc.machines.endpoint("mac1").expect("ep").expect("some").ip, "10.0.0.7");
}

#[tokio::test]
async fn build_streams_binary_with_digest() {
    let f = fixture();
    let token = enrolled(&f, "mac1").await["machine_token"].as_str().expect("token").to_owned();
    let response = send(&f.svc, "GET", "/v1/agents/build", REMOTE, Some(&token), "").await;
    let digest = response.headers().get(BUILD_HEADER).and_then(|v| v.to_str().ok()).map(str::to_owned);
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.expect("bytes");
    assert_eq!(&bytes[..], b"binary-bytes");
    assert_eq!(digest, Some(Tokens::sha256_hex(b"binary-bytes")));
}

#[tokio::test]
async fn build_requires_machine_token() {
    let f = fixture();
    assert_eq!(send(&f.svc, "GET", "/v1/agents/build", REMOTE, None, "").await.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn missing_build_file_is_not_found() {
    let mut f = fixture();
    let token = enrolled(&f, "mac1").await["machine_token"].as_str().expect("token").to_owned();
    let svc = Arc::get_mut(&mut f.svc).expect("unique");
    svc.helper_build = PathBuf::from("/nonexistent/helper");
    assert_eq!(send(&f.svc, "GET", "/v1/agents/build", REMOTE, Some(&token), "").await.status(), StatusCode::NOT_FOUND);
}
