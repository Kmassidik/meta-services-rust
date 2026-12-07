use super::*;
use axum::body::Body;
use axum::http::Request;
use ms_core::ManualClock;
use root_store::db::{Database, Migrations};
use root_store::RemoteMachine;
use tower::ServiceExt;

const NOW: i64 = 1_800_000_000;

fn service() -> Arc<OperatorService> {
    let db = Database::open_in_memory().expect("db");
    Migrations::migrate(&db).expect("migrate");
    Arc::new(OperatorService {
        machines: MachineStore::new(db.clone()),
        remote_machines: RemoteMachineStore::new(db.clone()),
        enrollments: EnrollmentStore::new(db.clone()),
        audit: AuditStore::new(db),
        clock: Arc::new(ManualClock::from_secs(NOW)),
        removed: Arc::new(NoRemovalHooks),
        offers: Arc::new(crate::helper_update::service::EmptyOffers),
    })
}

async fn call(svc: &Arc<OperatorService>, method: &str, uri: &str, body: &str) -> (StatusCode, Value) {
    let request = Request::builder().method(method).uri(uri).body(Body::from(body.to_owned())).expect("request");
    let response = operator_router().with_state(svc.clone()).oneshot(request).await.expect("response");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.expect("bytes");
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn enroll(svc: &OperatorService, name: &str) {
    svc.machines.enroll(name, &format!("hash-{name}"), "sealed", Some("10.0.0.2"), NOW).expect("enroll");
}

fn remote(name: &str) -> RemoteMachine {
    RemoteMachine {
        machine: name.into(), host: "h".into(), ssh_port: 22, ssh_user: "u".into(), fingerprint: "f".into(),
        level: "user".into(), box_dir: "/b".into(), ssh_directory: "/s".into(), agent_port: 9101, engine: "e".into(),
        key_name: None, key_file: None, key_marker: None, key_file_created: false, ssh_dir_created: false,
    }
}

#[tokio::test]
async fn lists_machines_sorted_by_name() {
    let svc = service();
    enroll(&svc, "b-box");
    enroll(&svc, "a-box");
    let (status, body) = call(&svc, "GET", "/api/machines", "").await;
    let names: Vec<&str> = body["machines"].as_array().expect("list").iter().filter_map(|m| m["name"].as_str()).collect();
    assert_eq!((status, names), (StatusCode::OK, vec!["a-box", "b-box"]));
}

#[tokio::test]
async fn empty_list_is_an_empty_array() {
    let (_, body) = call(&service(), "GET", "/api/machines", "").await;
    assert_eq!(body["machines"].as_array().map(Vec::len), Some(0));
}

#[tokio::test]
async fn gets_one_machine() {
    let svc = service();
    enroll(&svc, "box");
    let (status, body) = call(&svc, "GET", "/api/machines/box", "").await;
    assert_eq!((status, body["id"].as_str()), (StatusCode::OK, Some("box")));
}

#[tokio::test]
async fn unknown_machine_is_404() {
    assert_eq!(call(&service(), "GET", "/api/machines/nope", "").await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn delete_removes_and_audits() {
    let svc = service();
    enroll(&svc, "box");
    let (status, _) = call(&svc, "DELETE", "/api/machines/box", "").await;
    let actions: Vec<String> = svc.audit.list(5, None).expect("audit").into_iter().map(|e| e.action).collect();
    assert_eq!((status, actions), (StatusCode::NO_CONTENT, vec!["machine.remove".to_owned()]));
    assert_eq!(call(&svc, "GET", "/api/machines/box", "").await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn delete_unknown_is_404() {
    assert_eq!(call(&service(), "DELETE", "/api/machines/nope", "").await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn delete_of_ssh_machine_is_409_remote_machine() {
    let svc = service();
    enroll(&svc, "box");
    svc.remote_machines.save(&remote("box"), NOW).expect("save");
    let (status, body) = call(&svc, "DELETE", "/api/machines/box", "").await;
    assert_eq!((status, body["error"].as_str()), (StatusCode::CONFLICT, Some("remote_machine")));
    assert_eq!(call(&svc, "GET", "/api/machines/box", "").await.0, StatusCode::OK);
}

#[tokio::test]
async fn enrollment_is_created_with_token_and_expiry() {
    let svc = service();
    let (status, body) = call(&svc, "POST", "/api/enrollments", r#"{"name":"new-box"}"#).await;
    assert_eq!(status, StatusCode::CREATED);
    assert!(body["enrollment_token"].as_str().is_some_and(|t| t.len() >= 16));
    assert!(body["expires_at"].as_str().is_some_and(|t| t.ends_with('Z')));
}

#[tokio::test]
async fn enrollment_for_existing_machine_is_409() {
    let svc = service();
    enroll(&svc, "box");
    let (status, body) = call(&svc, "POST", "/api/enrollments", r#"{"name":"box"}"#).await;
    assert_eq!((status, body["error"].as_str()), (StatusCode::CONFLICT, Some("machine_exists")));
}

#[tokio::test]
async fn enrollment_rejects_bad_ip_and_extras() {
    let svc = service();
    assert_eq!(call(&svc, "POST", "/api/enrollments", r#"{"name":"x","ip":"nope"}"#).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(call(&svc, "POST", "/api/enrollments", r#"{"name":"x","zzz":1}"#).await.0, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn enrollment_is_audited_and_listed_newest_first() {
    let svc = service();
    call(&svc, "POST", "/api/enrollments", r#"{"name":"one"}"#).await;
    call(&svc, "POST", "/api/enrollments", r#"{"name":"two"}"#).await;
    let (_, body) = call(&svc, "GET", "/api/audit?limit=1", "").await;
    let entries = body["entries"].as_array().expect("entries");
    assert_eq!((entries.len(), entries[0]["target"].as_str()), (1, Some("two")));
}

#[tokio::test]
async fn audit_before_cursor_pages() {
    let svc = service();
    call(&svc, "POST", "/api/enrollments", r#"{"name":"one"}"#).await;
    call(&svc, "POST", "/api/enrollments", r#"{"name":"two"}"#).await;
    let (_, first) = call(&svc, "GET", "/api/audit?limit=1", "").await;
    let id = first["entries"][0]["id"].as_i64().expect("id");
    let (_, second) = call(&svc, "GET", &format!("/api/audit?before={id}"), "").await;
    assert_eq!(second["entries"][0]["target"].as_str(), Some("one"));
}
