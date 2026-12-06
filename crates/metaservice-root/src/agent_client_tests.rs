use super::*;
use axum::http::HeaderMap;
use axum::routing::{any, get};
use axum::Router;
use root_store::db::{Database, Migrations};
use root_store::HeartbeatRequest;

const NOW: i64 = 1_800_000_000;

fn endpoint(ip: &str, port: i64) -> AgentEndpoint {
    AgentEndpoint { ip: ip.to_owned(), port, sealed_command_token: "x".to_owned() }
}

pub(crate) fn heartbeat(port: i64) -> HeartbeatRequest {
    serde_json::from_value(serde_json::json!({
        "agent_port": port,
        "facts": {"os": "macos", "arch": "arm64", "cpu_cores": 4, "ram_total_mb": 1, "disk_total_gb": 1,
                  "free_ram_mb": 1, "free_disk_gb": 1, "gpu": [],
                  "capabilities": {"vm": true, "container": false, "gpu_in_vm": false, "gpu_in_container": false}},
        "workloads": []
    }))
    .expect("heartbeat")
}

struct Tunnel(Option<Option<u16>>);
impl TunnelRoutes for Tunnel {
    fn route(&self, _: &str) -> Option<Option<u16>> {
        self.0
    }
}

fn fixture(ip: &str, port: i64, route: Option<Option<u16>>) -> AgentClient {
    let db = Database::open_in_memory().expect("db");
    Migrations::migrate(&db).expect("migrate");
    let machines = MachineStore::new(db);
    let dir = tempfile::tempdir().expect("dir");
    let secrets = Arc::new(SecretBox::load_or_create(&dir.path().join("k.key")).expect("box"));
    machines.enroll("m1", "hash", &secrets.seal("cmd-token").expect("seal"), Some(ip), NOW).expect("enroll");
    machines.record_heartbeat("m1", &heartbeat(port), None, NOW).expect("beat");
    AgentClient::new(machines, secrets, Arc::new(Tunnel(route)))
}

async fn serve(router: Router) -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("addr").port();
    tokio::spawn(async move { axum::serve(listener, router).await });
    port
}

#[test]
fn no_route_uses_reported_address() {
    assert_eq!(address_of(&endpoint("10.0.0.5", 9101), None), Ok(("10.0.0.5".into(), 9101)));
}

#[test]
fn down_tunnel_is_unreachable_never_direct() {
    assert_eq!(address_of(&endpoint("10.0.0.5", 9101), Some(None)), Err(AgentCallFailure::Unreachable));
}

#[test]
fn open_tunnel_uses_loopback_port() {
    assert_eq!(address_of(&endpoint("10.0.0.5", 9101), Some(Some(7000))), Ok(("127.0.0.1".into(), 7000)));
}

#[test]
fn unknown_machine_was_never_heard_from() {
    let client = fixture("10.0.0.5", 9101, None);
    assert_eq!(client.target("nope", "http", "/x").unwrap_err(), AgentCallFailure::NeverHeardFrom);
}

#[test]
fn public_address_is_refused() {
    let client = fixture("8.8.8.8", 9101, None);
    assert_eq!(client.target("m1", "http", "/x").unwrap_err(), AgentCallFailure::NotAllowedAddress);
}

#[test]
fn target_carries_url_and_opened_token() {
    let client = fixture("192.168.1.9", 9101, None);
    let (url, token) = client.target("m1", "http", "/v1/ping").expect("target");
    assert_eq!((url.as_str(), token.as_str()), ("http://192.168.1.9:9101/v1/ping", "cmd-token"));
}

#[test]
fn down_tunnel_blocks_target() {
    let client = fixture("192.168.1.9", 9101, Some(None));
    assert_eq!(client.target("m1", "http", "/x").unwrap_err(), AgentCallFailure::Unreachable);
}

#[tokio::test]
async fn call_sends_bearer_and_command_id() {
    let router = Router::new().route("/echo", any(|headers: HeaderMap| async move {
        let auth = headers.get("authorization").and_then(|v| v.to_str().ok()).unwrap_or("").to_owned();
        let id = headers.get("x-command-id").and_then(|v| v.to_str().ok()).unwrap_or("").to_owned();
        axum::Json(serde_json::json!({"auth": auth, "id": id}))
    }));
    let port = serve(router).await;
    let client = fixture("127.0.0.1", 1, Some(Some(port)));
    let call = AgentCall { command_id: Some("c-1".into()), ..Default::default() };
    let reply = client.call("m1", "GET", "/echo", call).await.expect("reply");
    let json = reply.json.expect("json");
    assert_eq!((reply.status, json["auth"].as_str(), json["id"].as_str()), (200, Some("Bearer cmd-token"), Some("c-1")));
}

#[tokio::test]
async fn redirects_are_not_followed() {
    let router = Router::new().route("/r", get(|| async { axum::response::Redirect::temporary("/other") }));
    let port = serve(router).await;
    let client = fixture("127.0.0.1", 1, Some(Some(port)));
    let reply = client.call("m1", "GET", "/r", AgentCall::default()).await.expect("reply");
    assert_eq!(reply.status, 307);
}

#[tokio::test]
async fn oversized_reply_is_unreachable() {
    let router = Router::new().route("/big", get(|| async { "a".repeat(2048) }));
    let port = serve(router).await;
    let client = fixture("127.0.0.1", 1, Some(Some(port)));
    let call = AgentCall { max_bytes: Some(100), ..Default::default() };
    assert_eq!(client.call("m1", "GET", "/big", call).await.unwrap_err(), AgentCallFailure::Unreachable);
}

#[tokio::test]
async fn closed_port_is_unreachable() {
    let client = fixture("127.0.0.1", 1, Some(Some(1)));
    assert_eq!(client.call("m1", "GET", "/x", AgentCall::default()).await.unwrap_err(), AgentCallFailure::Unreachable);
}
