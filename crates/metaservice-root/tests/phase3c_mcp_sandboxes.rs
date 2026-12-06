//! Phase 3C integration tests: MCP Streamable HTTP + Operator routes, Sandboxes E2B API + Port Proxy + Panel routes.

use axum::body::{to_bytes, Body};
use axum::http::{header, Method, Request, StatusCode};
use metaservice_root::config::RootConfig;
use metaservice_root::sandboxes::auth::{
    envd_access_token, extract_label_from_host, is_valid_port_label, issue_port_token, port_label,
    verify_port_token, PortTokenRefusal,
};
use metaservice_root::server::operator_router;
use metaservice_root::setup_gate::SetupGate;
use metaservice_root::state::{AppState, Services};
use ms_core::{FixedClock, SecretBox};
use root_store::mcp_store::{McpQuotas, McpScope, McpTokenRules, NewMcpToken};
use root_store::sandboxes_store::ApiKeyRules;
use root_store::{Database, Migrations, SecurityDatabase};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::sync::Arc;
use tempfile::TempDir;
use tower::ServiceExt;

const NOW: i64 = 1_750_000_000;
const HOST: &str = "localhost:9100";
const ORIGIN: &str = "http://localhost:9100";

struct Harness {
    _dir: TempDir,
    state: AppState,
    cookie: String,
    csrf: String,
}

impl Harness {
    fn new() -> Self {
        let dir = TempDir::new().expect("tempdir");
        let db_path = dir.path().join("root.sqlite3");
        let sec_path = dir.path().join("security.sqlite3");
        let db = Database::open(&db_path).expect("open db");
        Migrations::migrate(&db).expect("migrate");
        let sec_db = SecurityDatabase::open(&sec_path).expect("open sec db");
        let key_bytes = [7u8; 32];
        let secret_box = SecretBox::from_key_bytes(&key_bytes).expect("secret box");
        let mut config = RootConfig::new(db_path.to_string_lossy().to_string());
        config.public_base_url = ORIGIN.to_string();
        config.sandbox_domain = "ruvio.site".to_string();
        let clock = Arc::new(FixedClock::new(NOW as f64));
        let gate = SetupGate::prepare(None, true, &config.env_file).expect("gate");
        let state = Arc::new(Services::new(config, db, sec_db, secret_box, clock, gate));
        state
            .admin
            .create("admin", "hash")
            .expect("create admin");
        let (session_id, csrf) = state.sessions.create("admin", NOW).expect("create session");
        let cookie = format!("ms_session={session_id}");
        Self {
            _dir: dir,
            state,
            cookie,
            csrf,
        }
    }

    async fn send(&self, req: Request<Body>) -> (StatusCode, axum::http::HeaderMap, Value) {
        let app = operator_router(self.state.clone());
        let resp = app.oneshot(req).await.expect("oneshot");
        let status = resp.status();
        let headers = resp.headers().clone();
        let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.expect("body");
        let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, headers, json)
    }

    fn op_get(&self, uri: &str) -> Request<Body> {
        Request::builder()
            .method(Method::GET)
            .uri(uri)
            .header(header::HOST, HOST)
            .header(header::COOKIE, &self.cookie)
            .body(Body::empty())
            .expect("req")
    }

    fn op_write(&self, method: Method, uri: &str, body: Value) -> Request<Body> {
        Request::builder()
            .method(method)
            .uri(uri)
            .header(header::HOST, HOST)
            .header(header::ORIGIN, ORIGIN)
            .header(header::COOKIE, &self.cookie)
            .header("x-csrf-token", &self.csrf)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .expect("req")
    }

    fn seed_mcp_token(&self, name: &str, scopes: BTreeSet<McpScope>) -> (String, String, String) {
        let person_id = format!("mp-{name}");
        self.state
            .mcp
            .people
            .create(&person_id, name, &scopes, McpQuotas::defaults(), NOW)
            .expect("create person");
        let raw_token = McpTokenRules::make();
        let token_id = format!("mt-{name}");
        self.state
            .mcp
            .tokens
            .create(&NewMcpToken {
                id: token_id.clone(),
                name: format!("{name}-tok"),
                prefix: McpTokenRules::display_prefix(&raw_token),
                person_id: person_id.clone(),
                token_hash: McpTokenRules::hash(&raw_token),
                scopes,
                created_by: "admin".to_string(),
                created_at: NOW,
                expires_at: NOW + 86_400,
            })
            .expect("create token");
        (person_id, token_id, raw_token)
    }

    fn seed_sandbox_key(&self) -> (String, String) {
        let team = self.state.sandboxes.teams.ensure_default_team(NOW).expect("team");
        let issued = ApiKeyRules::issue();
        let key_id = "sbk-test1".to_string();
        self.state
            .sandboxes
            .api_keys
            .create(&key_id, &team.id, &issued.prefix, &issued.secret_hash, NOW)
            .expect("create key");
        (key_id, issued.key)
    }
}

fn mcp_post(token: Option<&str>, body: Value) -> Request<Body> {
    let mut b = Request::builder()
        .method(Method::POST)
        .uri("/mcp")
        .header(header::HOST, HOST)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(t) = token {
        b = b.header(header::AUTHORIZATION, format!("Bearer {t}"));
    }
    b.body(Body::from(body.to_string())).expect("req")
}

#[tokio::test]
async fn mcp_get_and_delete_return_405_with_allow_post() {
    let h = Harness::new();
    for method in [Method::GET, Method::DELETE] {
        let req = Request::builder()
            .method(method)
            .uri("/mcp")
            .header(header::HOST, HOST)
            .body(Body::empty())
            .expect("req");
        let (status, headers, _) = h.send(req).await;
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(headers.get(header::ALLOW).and_then(|v| v.to_str().ok()), Some("POST"));
    }
}

#[tokio::test]
async fn mcp_missing_bearer_returns_401_with_www_authenticate() {
    let h = Harness::new();
    let (status, headers, _) = h.send(mcp_post(None, json!({"jsonrpc":"2.0","id":1,"method":"ping"}))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        headers.get(header::WWW_AUTHENTICATE).and_then(|v| v.to_str().ok()),
        Some("Bearer realm=\"metaservice\"")
    );
}

#[tokio::test]
async fn mcp_bad_origin_returns_403() {
    let h = Harness::new();
    let req = Request::builder()
        .method(Method::POST)
        .uri("/mcp")
        .header(header::HOST, HOST)
        .header(header::ORIGIN, "https://evil.example")
        .body(Body::from("{}"))
        .expect("req");
    let (status, _, _) = h.send(req).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn mcp_bad_token_lockout_after_10_attempts() {
    let h = Harness::new();
    for _ in 0..10 {
        let (status, _, _) = h.send(mcp_post(Some("msk_invalid"), json!({}))).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    let (status, _, _) = h.send(mcp_post(Some("msk_invalid"), json!({}))).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn mcp_batch_array_returns_invalid_request_32600() {
    let h = Harness::new();
    let (_, _, tok) = h.seed_mcp_token("alice", BTreeSet::from([McpScope::Read]));
    let (status, _, body) = h.send(mcp_post(Some(&tok), json!([{"jsonrpc":"2.0","id":1,"method":"ping"}]))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["error"]["code"], -32600);
}

#[tokio::test]
async fn mcp_notification_returns_202_accepted() {
    let h = Harness::new();
    let (_, _, tok) = h.seed_mcp_token("bob", BTreeSet::from([McpScope::Read]));
    let (status, _, _) = h.send(mcp_post(Some(&tok), json!({"jsonrpc":"2.0","method":"notifications/initialized"}))).await;
    assert_eq!(status, StatusCode::ACCEPTED);
}

#[tokio::test]
async fn mcp_initialize_negotiates_version_and_saves_client_info() {
    let h = Harness::new();
    let (_, tok_id, tok) = h.seed_mcp_token("carol", BTreeSet::from([McpScope::Read]));
    let (status, _, body) = h
        .send(mcp_post(
            Some(&tok),
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-03-26",
                    "clientInfo": { "name": "claude-code", "version": "1.2.3" }
                }
            }),
        ))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["result"]["protocolVersion"], "2025-03-26");
    let stored = h.state.mcp.tokens.get(&tok_id).expect("get").expect("some");
    assert_eq!(stored.client_name.as_deref(), Some("claude-code"));
    assert_eq!(stored.client_version.as_deref(), Some("1.2.3"));
}

#[tokio::test]
async fn mcp_ping_and_tools_list_return_9_tools() {
    let h = Harness::new();
    let (_, _, tok) = h.seed_mcp_token("dave", BTreeSet::from([McpScope::Read]));
    let (s1, _, b1) = h.send(mcp_post(Some(&tok), json!({"jsonrpc":"2.0","id":"p1","method":"ping"}))).await;
    assert_eq!(s1, StatusCode::OK);
    assert_eq!(b1["id"], "p1");
    let (s2, _, b2) = h.send(mcp_post(Some(&tok), json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}))).await;
    assert_eq!(s2, StatusCode::OK);
    assert_eq!(b2["result"]["tools"].as_array().map(Vec::len), Some(9));
}

#[tokio::test]
async fn mcp_tools_call_omits_structured_content_without_version_header() {
    let h = Harness::new();
    let (_, _, tok) = h.seed_mcp_token("erin", BTreeSet::from([McpScope::Read]));
    let (status, _, body) = h
        .send(mcp_post(
            Some(&tok),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"list_machines","arguments":{}}}),
        ))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["result"].get("structuredContent").is_none());
    assert_eq!(body["result"]["isError"], false);
}

#[tokio::test]
async fn mcp_tools_call_includes_structured_content_with_2025_06_18_header() {
    let h = Harness::new();
    let (_, _, tok) = h.seed_mcp_token("frank", BTreeSet::from([McpScope::Read]));
    let req = Request::builder()
        .method(Method::POST)
        .uri("/mcp")
        .header(header::HOST, HOST)
        .header(header::AUTHORIZATION, format!("Bearer {tok}"))
        .header("mcp-protocol-version", "2025-06-18")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"list_machines","arguments":{}}}).to_string(),
        ))
        .expect("req");
    let (status, _, body) = h.send(req).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["result"].get("structuredContent").is_some());
}

#[tokio::test]
async fn mcp_create_vm_with_gpu_sets_container_kind_and_checks_scope() {
    let h = Harness::new();
    let (_, _, tok_no_gpu) = h.seed_mcp_token("grace", BTreeSet::from([McpScope::Read, McpScope::Create]));
    let (_, _, b_refused) = h
        .send(mcp_post(
            Some(&tok_no_gpu),
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"create_vm","arguments":{"machine":"m1","gpu_memory_gb":4}}}),
        ))
        .await;
    assert_eq!(b_refused["result"]["isError"], true);

    let (_, _, tok_gpu) = h.seed_mcp_token("heidi", BTreeSet::from([McpScope::Read, McpScope::Create, McpScope::Gpu]));
    let req = Request::builder()
        .method(Method::POST)
        .uri("/mcp")
        .header(header::HOST, HOST)
        .header(header::AUTHORIZATION, format!("Bearer {tok_gpu}"))
        .header("mcp-protocol-version", "2025-06-18")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"create_vm","arguments":{"machine":"m1","gpu_memory_gb":4}}}).to_string(),
        ))
        .expect("req");
    let (_, _, b_ok) = h.send(req).await;
    assert_eq!(b_ok["result"]["isError"], false);
    assert_eq!(b_ok["result"]["structuredContent"]["kind"], "container");
}

#[tokio::test]
async fn mcp_disabled_person_token_returns_401() {
    let h = Harness::new();
    let (pid, _, tok) = h.seed_mcp_token("ivan", BTreeSet::from([McpScope::Read]));
    h.state.mcp.people.disable(&pid, NOW).expect("disable");
    let (status, _, _) = h.send(mcp_post(Some(&tok), json!({"jsonrpc":"2.0","id":1,"method":"ping"}))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn mcp_operator_routes_crud_and_approvals_404() {
    let h = Harness::new();
    let (s_info, _, b_info) = h.send(h.op_get("/api/mcp/info")).await;
    assert_eq!(s_info, StatusCode::OK);
    assert_eq!(b_info["endpoint"], format!("{ORIGIN}/mcp"));

    let (s_add, _, b_add) = h
        .send(h.op_write(Method::POST, "/api/mcp/people", json!({"name":"judy","scopes":["read","create"]})))
        .await;
    assert_eq!(s_add, StatusCode::CREATED);
    let pid = b_add["person"]["id"].as_str().expect("pid").to_string();

    let (s_patch, _, _) = h
        .send(h.op_write(Method::PATCH, &format!("/api/mcp/people/{pid}"), json!({"scopes":["read","create","destroy"]})))
        .await;
    assert_eq!(s_patch, StatusCode::OK);

    let (s_tok, _, b_tok) = h
        .send(h.op_write(Method::POST, "/api/mcp/tokens", json!({"person_id":pid,"name":"laptop"})))
        .await;
    assert_eq!(s_tok, StatusCode::CREATED);
    assert!(b_tok["token"].as_str().unwrap_or("").starts_with("msk_"));
    let tid = b_tok["info"]["id"].as_str().expect("tid").to_string();

    let (s_rev, _, _) = h.send(h.op_write(Method::DELETE, &format!("/api/mcp/tokens/{tid}"), json!({}))).await;
    assert_eq!(s_rev, StatusCode::OK);

    let (s_dis, _, _) = h.send(h.op_write(Method::POST, &format!("/api/mcp/people/{pid}/disable"), json!({}))).await;
    assert_eq!(s_dis, StatusCode::OK);
    let (s_en, _, _) = h.send(h.op_write(Method::POST, &format!("/api/mcp/people/{pid}/enable"), json!({}))).await;
    assert_eq!(s_en, StatusCode::OK);

    let (s_act, _, _) = h.send(h.op_get("/api/mcp/activity?limit=10")).await;
    assert_eq!(s_act, StatusCode::OK);

    // /api/mcp/approvals MUST 404
    let (s_404, _, _) = h.send(h.op_get("/api/mcp/approvals")).await;
    assert_eq!(s_404, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn sandbox_public_api_rejects_cookie_with_401_session_cookie() {
    let h = Harness::new();
    let (_, key) = h.seed_sandbox_key();
    let req = Request::builder()
        .method(Method::GET)
        .uri("/v2/sandboxes")
        .header(header::HOST, HOST)
        .header("x-api-key", &key)
        .header(header::COOKIE, "ms_session=abc")
        .body(Body::empty())
        .expect("req");
    let (status, _, body) = h.send(req).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["code"], 401);
    assert_eq!(body["error_code"], "session_cookie");
}

#[tokio::test]
async fn sandbox_public_api_accepts_x_api_key_and_bearer_and_rejects_revoked() {
    let h = Harness::new();
    let (key_id, key) = h.seed_sandbox_key();
    let r1 = Request::builder()
        .method(Method::GET)
        .uri("/v2/sandboxes")
        .header(header::HOST, HOST)
        .header("x-api-key", &key)
        .body(Body::empty())
        .expect("req");
    let (s1, _, _) = h.send(r1).await;
    assert_eq!(s1, StatusCode::OK);

    let r2 = Request::builder()
        .method(Method::GET)
        .uri("/v2/sandboxes")
        .header(header::HOST, HOST)
        .header(header::AUTHORIZATION, format!("Bearer {key}"))
        .body(Body::empty())
        .expect("req");
    let (s2, _, _) = h.send(r2).await;
    assert_eq!(s2, StatusCode::OK);

    let team = h.state.sandboxes.teams.ensure_default_team(NOW).expect("team");
    h.state.sandboxes.api_keys.revoke(&key_id, &team.id, NOW).expect("revoke");
    let r3 = Request::builder()
        .method(Method::GET)
        .uri("/v2/sandboxes")
        .header(header::HOST, HOST)
        .header("x-api-key", &key)
        .body(Body::empty())
        .expect("req");
    let (s3, _, b3) = h.send(r3).await;
    assert_eq!(s3, StatusCode::UNAUTHORIZED);
    assert_eq!(b3["error_code"], "revoked_key");
}

#[tokio::test]
async fn sandbox_public_api_full_lifecycle_and_port_exposure() {
    let h = Harness::new();
    let (_, key) = h.seed_sandbox_key();

    // Create
    let r_create = Request::builder()
        .method(Method::POST)
        .uri("/v2/sandboxes")
        .header(header::HOST, HOST)
        .header("x-api-key", &key)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json!({"templateID":"python","timeout":600}).to_string()))
        .expect("req");
    let (s_cr, _, b_cr) = h.send(r_create).await;
    assert_eq!(s_cr, StatusCode::CREATED);
    let sid = b_cr["sandboxID"].as_str().expect("sid").to_string();
    assert_eq!(b_cr["envdAccessToken"].as_str(), Some(envd_access_token(&h.state.secret_box, &sid).as_str()));

    // Detail
    let r_det = Request::builder().method(Method::GET).uri(format!("/sandboxes/{sid}")).header(header::HOST, HOST).header("x-api-key", &key).body(Body::empty()).expect("req");
    assert_eq!(h.send(r_det).await.0, StatusCode::OK);

    // Timeout
    let r_to = Request::builder().method(Method::POST).uri(format!("/sandboxes/{sid}/timeout")).header(header::HOST, HOST).header("x-api-key", &key).header(header::CONTENT_TYPE, "application/json").body(Body::from(json!({"timeout":900}).to_string())).expect("req");
    assert_eq!(h.send(r_to).await.0, StatusCode::NO_CONTENT);

    // Expose port (1st -> 201, 2nd -> 200 same label)
    let r_p1 = Request::builder().method(Method::POST).uri(format!("/v2/sandboxes/{sid}/ports")).header(header::HOST, HOST).header("x-api-key", &key).header(header::CONTENT_TYPE, "application/json").body(Body::from(json!({"port":8080}).to_string())).expect("req");
    let (s_p1, _, b_p1) = h.send(r_p1).await;
    assert_eq!(s_p1, StatusCode::CREATED);
    let label = b_p1["label"].as_str().expect("label").to_string();
    assert!(is_valid_port_label(&label));
    assert_eq!(label, port_label(&h.state.secret_box, &sid, 8080));

    let r_p2 = Request::builder().method(Method::POST).uri(format!("/v2/sandboxes/{sid}/ports")).header(header::HOST, HOST).header("x-api-key", &key).header(header::CONTENT_TYPE, "application/json").body(Body::from(json!({"port":8080}).to_string())).expect("req");
    let (s_p2, _, b_p2) = h.send(r_p2).await;
    assert_eq!(s_p2, StatusCode::OK);
    assert_eq!(b_p2["label"], label);

    // Pause -> Connect (resumes -> 201) -> Connect again (running -> 200)
    let r_pause = Request::builder().method(Method::POST).uri(format!("/sandboxes/{sid}/pause")).header(header::HOST, HOST).header("x-api-key", &key).body(Body::empty()).expect("req");
    assert_eq!(h.send(r_pause).await.0, StatusCode::NO_CONTENT);

    let r_c1 = Request::builder().method(Method::POST).uri(format!("/v2/sandboxes/{sid}/connect")).header(header::HOST, HOST).header("x-api-key", &key).body(Body::from("{}")).expect("req");
    assert_eq!(h.send(r_c1).await.0, StatusCode::CREATED);

    let r_c2 = Request::builder().method(Method::POST).uri(format!("/v2/sandboxes/{sid}/connect")).header(header::HOST, HOST).header("x-api-key", &key).body(Body::from("{}")).expect("req");
    assert_eq!(h.send(r_c2).await.0, StatusCode::OK);

    // Metrics & Delete
    let r_met = Request::builder().method(Method::GET).uri(format!("/sandboxes/{sid}/metrics")).header(header::HOST, HOST).header("x-api-key", &key).body(Body::empty()).expect("req");
    assert_eq!(h.send(r_met).await.0, StatusCode::OK);

    let r_del = Request::builder().method(Method::DELETE).uri(format!("/sandboxes/{sid}")).header(header::HOST, HOST).header("x-api-key", &key).body(Body::empty()).expect("req");
    assert_eq!(h.send(r_del).await.0, StatusCode::NO_CONTENT);
}

#[test]
fn sandbox_port_label_and_token_crypto_rules() {
    let secret_box = SecretBox::from_key_bytes(&[9u8; 32]).expect("sb");
    let label = port_label(&secret_box, "sbx-abc", 3000);
    assert_eq!(label.len(), 16);
    assert!(is_valid_port_label(&label));
    assert_eq!(
        extract_label_from_host(Some(&format!("{label}.ruvio.site:9100")), "ruvio.site"),
        Some(label.clone())
    );
    assert_eq!(extract_label_from_host(Some("meta.ruvio.site"), "ruvio.site"), None);

    let (token, exp) = issue_port_token(&secret_box, &label, "sbx-abc", 3000, NOW);
    assert_eq!(exp, NOW + 900);
    let claims = verify_port_token(&secret_box, &token, &label, NOW + 100).expect("valid");
    assert_eq!(claims.sandbox, "sbx-abc");
    assert_eq!(claims.port, 3000);
    assert_eq!(
        verify_port_token(&secret_box, &token, &label, NOW + 901),
        Err(PortTokenRefusal::Expired)
    );
    assert_eq!(
        verify_port_token(&secret_box, &token, "aaaaaaaaaaaaaaaa", NOW + 100),
        Err(PortTokenRefusal::WrongLabel)
    );
}

#[tokio::test]
async fn sandbox_port_proxy_intercepts_before_health_and_passes_non_port_hosts() {
    let h = Harness::new();
    // Normal host reaches /health -> 200
    let normal = Request::builder()
        .method(Method::GET)
        .uri("/health")
        .header(header::HOST, HOST)
        .body(Body::empty())
        .expect("req");
    assert_eq!(h.send(normal).await.0, StatusCode::OK);

    // Port host on /health WITHOUT token is intercepted -> 401
    let label = port_label(&h.state.secret_box, "sbx-unknown", 8080);
    let port_host = format!("{label}.ruvio.site");
    let no_tok = Request::builder()
        .method(Method::GET)
        .uri("/health")
        .header(header::HOST, &port_host)
        .body(Body::empty())
        .expect("req");
    assert_eq!(h.send(no_tok).await.0, StatusCode::UNAUTHORIZED);

    // Port host WITH valid token for unknown label -> 502
    let (tok, _) = issue_port_token(&h.state.secret_box, &label, "sbx-unknown", 8080, NOW);
    let unknown_lbl = Request::builder()
        .method(Method::GET)
        .uri(format!("/health?token={tok}"))
        .header(header::HOST, &port_host)
        .body(Body::empty())
        .expect("req");
    assert_eq!(h.send(unknown_lbl).await.0, StatusCode::BAD_GATEWAY);
}

#[tokio::test]
async fn sandbox_panel_routes_keys_sandboxes_and_usage() {
    let h = Harness::new();
    let (s_mk, _, b_mk) = h.send(h.op_write(Method::POST, "/api/sandboxes/keys", json!({}))).await;
    assert_eq!(s_mk, StatusCode::CREATED);
    let key_id = b_mk["id"].as_str().expect("id").to_string();
    assert!(b_mk["key"].as_str().unwrap_or("").starts_with("msb_"));

    let (s_lk, _, b_lk) = h.send(h.op_get("/api/sandboxes/keys")).await;
    assert_eq!(s_lk, StatusCode::OK);
    assert_eq!(b_lk["keys"].as_array().map(Vec::len), Some(1));

    let (s_ls, _, _) = h.send(h.op_get("/api/sandboxes")).await;
    assert_eq!(s_ls, StatusCode::OK);

    let (s_u, _, b_u) = h.send(h.op_get("/api/sandboxes/usage?days=7")).await;
    assert_eq!(s_u, StatusCode::OK);
    assert_eq!(b_u["days"], 7);

    let (s_rk, _, _) = h.send(h.op_write(Method::DELETE, &format!("/api/sandboxes/keys/{key_id}"), json!({}))).await;
    assert_eq!(s_rk, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn mcp_unknown_method_returns_32601() {
    let h = Harness::new();
    let (_, _, tok) = h.seed_mcp_token("kyle", BTreeSet::from([McpScope::Read]));
    let (status, _, body) = h.send(mcp_post(Some(&tok), json!({"jsonrpc":"2.0","id":9,"method":"bogus/method"}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["error"]["code"], -32601);
}

#[tokio::test]
async fn mcp_unknown_tool_returns_32602() {
    let h = Harness::new();
    let (_, _, tok) = h.seed_mcp_token("liam", BTreeSet::from([McpScope::Read]));
    let (status, _, body) = h
        .send(mcp_post(
            Some(&tok),
            json!({"jsonrpc":"2.0","id":10,"method":"tools/call","params":{"name":"no_such_tool","arguments":{}}}),
        ))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["error"]["code"], -32602);
}

#[tokio::test]
async fn mcp_create_vm_scope_refused_without_create_scope() {
    let h = Harness::new();
    let (_, _, tok) = h.seed_mcp_token("mia", BTreeSet::from([McpScope::Read]));
    let (_, _, body) = h
        .send(mcp_post(
            Some(&tok),
            json!({"jsonrpc":"2.0","id":11,"method":"tools/call","params":{"name":"create_vm","arguments":{"machine":"m1"}}}),
        ))
        .await;
    assert_eq!(body["result"]["isError"], true);
}

#[tokio::test]
async fn mcp_list_vms_and_get_request_flow() {
    let h = Harness::new();
    let (_, _, tok) = h.seed_mcp_token("noah", BTreeSet::from([McpScope::Read, McpScope::Create]));
    let req_create = Request::builder()
        .method(Method::POST)
        .uri("/mcp")
        .header(header::HOST, HOST)
        .header(header::AUTHORIZATION, format!("Bearer {tok}"))
        .header("mcp-protocol-version", "2025-06-18")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"create_vm","arguments":{"machine":"m1","size":"small"}}}).to_string(),
        ))
        .expect("req");
    let (_, _, b_cr) = h.send(req_create).await;
    let req_id = b_cr["result"]["structuredContent"]["request_id"].as_str().expect("rid").to_string();

    let req_get = Request::builder()
        .method(Method::POST)
        .uri("/mcp")
        .header(header::HOST, HOST)
        .header(header::AUTHORIZATION, format!("Bearer {tok}"))
        .header("mcp-protocol-version", "2025-06-18")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"get_request","arguments":{"request_id":req_id}}}).to_string(),
        ))
        .expect("req");
    let (_, _, b_get) = h.send(req_get).await;
    assert_eq!(b_get["result"]["isError"], false);
    assert_eq!(b_get["result"]["structuredContent"]["kind"], "create");

    let req_list = Request::builder()
        .method(Method::POST)
        .uri("/mcp")
        .header(header::HOST, HOST)
        .header(header::AUTHORIZATION, format!("Bearer {tok}"))
        .header("mcp-protocol-version", "2025-06-18")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"list_vms","arguments":{}}}).to_string(),
        ))
        .expect("req");
    let (_, _, b_list) = h.send(req_list).await;
    assert_eq!(b_list["result"]["structuredContent"]["vms"].as_array().map(Vec::len), Some(1));
}

#[tokio::test]
async fn sandbox_public_api_rejects_disagreeing_x_api_key_and_bearer() {
    let h = Harness::new();
    let (_, key) = h.seed_sandbox_key();
    let req = Request::builder()
        .method(Method::GET)
        .uri("/v2/sandboxes")
        .header(header::HOST, HOST)
        .header("x-api-key", &key)
        .header(header::AUTHORIZATION, "Bearer msb_00000000_different")
        .body(Body::empty())
        .expect("req");
    let (status, _, body) = h.send(req).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["error_code"], "invalid_key");
}

#[tokio::test]
async fn sandbox_port_proxy_rejects_expired_and_wrong_label_tokens() {
    let h = Harness::new();
    let label = port_label(&h.state.secret_box, "sbx-1", 8080);
    let other_label = port_label(&h.state.secret_box, "sbx-2", 8080);
    let port_host = format!("{label}.ruvio.site");

    // Expired token (issued 2000s ago -> expired 1100s ago)
    let (expired_tok, _) = issue_port_token(&h.state.secret_box, &label, "sbx-1", 8080, NOW - 2_000);
    let r_exp = Request::builder()
        .method(Method::GET)
        .uri("/")
        .header(header::HOST, &port_host)
        .header("x-port-token", &expired_tok)
        .body(Body::empty())
        .expect("req");
    let (s_exp, _, b_exp) = h.send(r_exp).await;
    assert_eq!(s_exp, StatusCode::UNAUTHORIZED);
    assert_eq!(b_exp["error_code"], "token_expired");

    // Wrong label token
    let (wrong_tok, _) = issue_port_token(&h.state.secret_box, &other_label, "sbx-2", 8080, NOW);
    let r_wrong = Request::builder()
        .method(Method::GET)
        .uri("/")
        .header(header::HOST, &port_host)
        .header("x-port-token", &wrong_tok)
        .body(Body::empty())
        .expect("req");
    let (s_w, _, b_w) = h.send(r_wrong).await;
    assert_eq!(s_w, StatusCode::UNAUTHORIZED);
    assert_eq!(b_w["error_code"], "wrong_label");
}

#[tokio::test]
async fn sandbox_panel_pause_and_kill_sandbox() {
    let h = Harness::new();
    let (_, key) = h.seed_sandbox_key();
    let r_cr = Request::builder()
        .method(Method::POST)
        .uri("/v2/sandboxes")
        .header(header::HOST, HOST)
        .header("x-api-key", &key)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from("{}"))
        .expect("req");
    let (_, _, b_cr) = h.send(r_cr).await;
    let sid = b_cr["sandboxID"].as_str().expect("sid").to_string();

    let (s_p, _, _) = h.send(h.op_write(Method::POST, &format!("/api/sandboxes/{sid}/pause"), json!({}))).await;
    assert_eq!(s_p, StatusCode::NO_CONTENT);

    let (s_k, _, _) = h.send(h.op_write(Method::POST, &format!("/api/sandboxes/{sid}/kill"), json!({}))).await;
    assert_eq!(s_k, StatusCode::NO_CONTENT);
}
