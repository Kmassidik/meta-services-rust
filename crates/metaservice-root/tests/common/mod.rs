//! Shared harness: boots the operator/agent routers in-process and drives them with `oneshot`.
#![allow(dead_code)]

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use metaservice_root::config::RootConfig;
use metaservice_root::server::{agent_router, operator_router};
use metaservice_root::setup_gate::SetupGate;
use metaservice_root::state::{AppState, Services};
use ms_core::{ManualClock, SecretBox};
use root_store::{Database, Migrations};
use serde_json::Value;
use std::net::SocketAddr;
use std::sync::Arc;
use tower::ServiceExt;

pub const SETUP_TOKEN: &str = "0123456789abcdef-setup";
pub const PASSWORD: &str = "correct horse battery";
pub const HTTPS_URL: &str = "https://meta.example";

pub struct Reply {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub raw: Vec<u8>,
}

impl Reply {
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.raw).unwrap_or(Value::Null)
    }
    pub fn header(&self, name: &str) -> String {
        self.headers.get(name).and_then(|v| v.to_str().ok()).unwrap_or("").to_string()
    }
    pub fn error_code(&self) -> String {
        self.json()["error"]["code"].as_str().unwrap_or("").to_string()
    }
}

pub struct Harness {
    pub state: AppState,
    pub operator: Router,
    pub agent: Router,
    pub clock: Arc<ManualClock>,
    pub public_url: String,
}

pub fn config_for(public_url: &str, ui_dir: &str) -> RootConfig {
    let mut config = RootConfig::new(":memory:");
    config.public_base_url = public_url.to_string();
    config.ui_directory = ui_dir.to_string();
    config
}

pub fn harness() -> Harness {
    harness_with(config_for("http://localhost:9100", "/nonexistent-ui"))
}

pub fn harness_with(config: RootConfig) -> Harness {
    let database = Database::open_in_memory().unwrap();
    Migrations::migrate(&database).unwrap();
    let security = Database::open_in_memory().unwrap();
    let secret_box = SecretBox::from_key_bytes(&[9u8; 32]).unwrap();
    let clock = Arc::new(ManualClock::new(1_800_000_000.0));
    let gate = SetupGate::new(Some(SETUP_TOKEN.to_string()), "/nonexistent/.env");
    let public_url = config.public_base_url.clone();
    let state = Arc::new(Services::new(config, database, security, secret_box, clock.clone(), gate));
    Harness {
        operator: operator_router(state.clone()),
        agent: agent_router(state.clone()),
        state,
        clock,
        public_url,
    }
}

pub fn host_of(url: &str) -> String {
    url.split("://").nth(1).unwrap_or(url).to_string()
}

impl Harness {
    /// A request from `peer` with the default Host and, for POSTs, the matching Origin.
    pub async fn send(&self, method: &str, path: &str, extra: &[(&str, &str)], body: Option<&str>) -> Reply {
        self.send_from("203.0.113.9", method, path, extra, body).await
    }

    pub async fn send_from(&self, peer: &str, method: &str, path: &str, extra: &[(&str, &str)], body: Option<&str>) -> Reply {
        call(&self.operator, peer, &self.public_url, method, path, extra, body.map(|b| b.as_bytes().to_vec())).await
    }

    pub async fn setup(&self, username: &str) -> Reply {
        let body = serde_json::json!({"username": username, "password": PASSWORD, "confirm": PASSWORD, "setup_token": SETUP_TOKEN});
        self.send("POST", "/api/auth/setup", &[], Some(&body.to_string())).await
    }

    pub async fn login(&self, username: &str, password: &str) -> Reply {
        let body = serde_json::json!({"username": username, "password": password});
        self.send("POST", "/api/auth/login", &[], Some(&body.to_string())).await
    }

    /// Sets up the admin and returns (cookie header value, csrf token).
    pub async fn signed_in(&self) -> (String, String) {
        let reply = self.setup("operator").await;
        assert_eq!(reply.status, StatusCode::CREATED, "{:?}", String::from_utf8_lossy(&reply.raw));
        (cookie_pair(&reply), reply.json()["csrf_token"].as_str().unwrap().to_string())
    }
}

/// `name=value` of the first Set-Cookie header.
pub fn cookie_pair(reply: &Reply) -> String {
    reply.header("set-cookie").split(';').next().unwrap_or("").to_string()
}

pub async fn call(
    app: &Router,
    peer: &str,
    public_url: &str,
    method: &str,
    path: &str,
    extra: &[(&str, &str)],
    body: Option<Vec<u8>>,
) -> Reply {
    let mut builder = Request::builder().method(Method::from_bytes(method.as_bytes()).unwrap()).uri(path);
    let given = |name: &str| extra.iter().any(|(n, _)| n.eq_ignore_ascii_case(name));
    if !given("host") {
        builder = builder.header("host", host_of(public_url));
    }
    if method == "POST" && !given("origin") {
        builder = builder.header("origin", public_url);
    }
    for (name, value) in extra.iter().filter(|(_, v)| !v.is_empty() || true) {
        builder = builder.header(*name, *value);
    }
    let mut request = builder.body(Body::from(body.unwrap_or_default())).unwrap();
    let address: SocketAddr = format!("{peer}:50000").parse().unwrap();
    request.extensions_mut().insert(ConnectInfo(address));
    let response = app.clone().oneshot(request).await.unwrap();
    let (parts, body) = response.into_parts();
    let raw = body.collect().await.unwrap().to_bytes().to_vec();
    Reply { status: parts.status, headers: parts.headers, raw }
}
