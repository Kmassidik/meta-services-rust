//! Phase 3B integration & unit tests: Monitor, Office SNMP, Storage, and Security.

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use http_body_util::BodyExt;
use metaservice_root::config::RootConfig;
use metaservice_root::monitor::history::{stagger_offset_ms, HistoryPoint, StatsHistory, MAX_HISTORY_POINTS};
use metaservice_root::monitor::stats_parse::{
    parse_machine_stats, StatsParseError, MAX_STATS_BYTES, UNKNOWN_GPU_VENDOR,
};
use metaservice_root::office::sampler::{
    error_phrase, PHRASE_REFUSED, PHRASE_TIMEOUT, PHRASE_UNEXPECTED,
};
use metaservice_root::office::snmp_ber::{
    decode_integer, decode_oid, decode_tlv, decode_uint, encode_integer, encode_oid, encode_uint,
    TAG_COUNTER32, TAG_COUNTER64,
};
use metaservice_root::office::snmp_v2c::{
    counter_delta_bytes, decode_response, encode_get_request, encode_get_response, instance_oid,
    OfficeCounter, SnmpError, SnmpValue, VarBind, COUNTER32_MODULUS, MAX_BYTES_PER_INTERVAL,
    OID_IF_HC_IN_OCTETS,
};
use metaservice_root::server::operator_router;
use metaservice_root::setup_gate::SetupGate;
use metaservice_root::state::{AppState, Services};
use metaservice_root::storage::parse::{
    parse_storage_payload, validate_tree, StorageNode, StorageParseError, MAX_STORAGE_BYTES,
};
use ms_core::{FixedClock, SecretBox};
use root_store::security_store::{
    SecurityBaseline, SecurityEventType, SecurityHelperEvent, SecurityPull,
};
use root_store::{Database, Migrations, SecurityDatabase};
use serde_json::{json, Value};
use std::sync::Arc;
use tempfile::TempDir;
use tower::ServiceExt;

const NOW: i64 = 1_770_000_000;

struct TestApp {
    _dir: TempDir,
    state: AppState,
    cookie: String,
    csrf: String,
}

impl TestApp {
    fn new() -> Self {
        let dir = TempDir::new().expect("tempdir");
        let db_path = dir.path().join("root.sqlite3");
        let database = Database::open(&db_path).expect("open db");
        Migrations::migrate(&database).expect("migrate db");
        let sec_path = SecurityDatabase::path_besides(&db_path);
        let security_db = SecurityDatabase::open(&sec_path).expect("open sec db");
        let secret_box = SecretBox::load_or_create(&dir.path().join("secret.key")).expect("key");
        let clock = Arc::new(FixedClock::new(NOW as f64));
        let mut config = RootConfig::new(db_path.to_string_lossy().to_string());
        config.public_base_url = "http://localhost:9100".into();
        let gate = SetupGate::prepare(None, true, &config.env_file).expect("gate");
        let state = Arc::new(Services::new(config, database, security_db, secret_box, clock, gate));
        let (token, csrf) = state
            .sessions
            .create("admin", NOW)
            .expect("create session");
        Self {
            _dir: dir,
            state,
            cookie: format!("ms_session={token}"),
            csrf,
        }
    }

    async fn get(&self, uri: &str) -> (StatusCode, Value) {
        let router = operator_router(self.state.clone());
        let req = Request::builder()
            .method("GET")
            .uri(uri)
            .header(header::HOST, "localhost:9100")
            .header(header::COOKIE, &self.cookie)
            .body(Body::empty())
            .expect("req");
        let resp = router.oneshot(req).await.expect("oneshot");
        let status = resp.status();
        let bytes = resp.into_body().collect().await.expect("body").to_bytes();
        let json: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, json)
    }

    async fn post(&self, uri: &str) -> (StatusCode, Value) {
        let router = operator_router(self.state.clone());
        let req = Request::builder()
            .method("POST")
            .uri(uri)
            .header(header::HOST, "localhost:9100")
            .header(header::ORIGIN, "http://localhost:9100")
            .header(header::COOKIE, &self.cookie)
            .header("x-csrf-token", &self.csrf)
            .body(Body::empty())
            .expect("req");
        let resp = router.oneshot(req).await.expect("oneshot");
        let status = resp.status();
        let bytes = resp.into_body().collect().await.expect("body").to_bytes();
        let json: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, json)
    }
}

fn sample_stats_json() -> Value {
    json!({
        "taken_at": "2026-12-06T20:00:00Z",
        "measuring": false,
        "uptime_seconds": 12345,
        "cpu": {
            "core_count": 8,
            "total_percent": 42.5,
            "cores_percent": [10.0, 20.0, 150.0, -5.0],
            "load": { "one": 1.2, "five": 1.5, "fifteen": 1.8 },
            "physical_cores": 4,
            "temperature_celsius": 55.0
        },
        "memory": {
            "total_bytes": 16000000000_i64,
            "used_bytes": 8000000000_i64,
            "cached_bytes": 2000000000_i64,
            "free_bytes": 6000000000_i64,
            "swap_total_bytes": 0,
            "swap_used_bytes": 0
        },
        "disks": [{
            "mount": "/",
            "name": "root",
            "fs": "apfs",
            "total_bytes": 500000000000_i64,
            "used_bytes": 200000000000_i64,
            "free_bytes": 300000000000_i64
        }],
        "network": {
            "received_total_bytes": 1000,
            "sent_total_bytes": 2000,
            "received_bytes_per_second": 500.0,
            "sent_bytes_per_second": 250.0,
            "primary_interface": "en0",
            "primary_received_bytes_per_second": 400.0,
            "primary_sent_bytes_per_second": 200.0
        },
        "gpus": [{
            "name": "RTX 5090",
            "utilization_percent": 75.0,
            "memory_used_bytes": 4096,
            "memory_total_bytes": 32768,
            "temperature_celsius": 65.0,
            "vendor": "nvidia",
            "power_watts": 300.0
        }],
        "power_watts": 420.0,
        "processes": [{
            "pid": 100,
            "name": "swift",
            "user": "luca",
            "cpu_percent": 12.5,
            "memory_bytes": 1024000,
            "threads": 4
        }]
    })
}

// ── 1. Monitor: Stats Parsing & Sanitization ──────────────────────────────────

#[test]
fn stats_parse_valid_and_clamps_required_fields() {
    let bytes = serde_json::to_vec(&sample_stats_json()).unwrap();
    let parsed = parse_machine_stats(&bytes).expect("valid stats");
    assert_eq!(parsed.cpu.core_count, 8);
    assert_eq!(parsed.cpu.cores_percent.as_ref().unwrap(), &[10.0, 20.0, 100.0, 0.0]);
    assert_eq!(parsed.power_watts, Some(420.0));
}

#[test]
fn stats_parse_rejects_oversized_payload() {
    let big = vec![b' '; MAX_STATS_BYTES + 1];
    assert_eq!(parse_machine_stats(&big), Err(StatsParseError::TooBig));
}

#[test]
fn stats_parse_rejects_malformed_json() {
    assert_eq!(parse_machine_stats(b"{not json"), Err(StatsParseError::NotAnAnswer));
}

#[test]
fn stats_parse_drops_out_of_range_optional_sensors() {
    let mut val = sample_stats_json();
    val["cpu"]["temperature_celsius"] = json!(0.0); // below MIN_CELSIUS (1.0)
    val["power_watts"] = json!(99999.0); // above MAX_WATTS (2000.0)
    val["cpu_core_voltage"] = json!(12.0); // above MAX_VOLTAGE (5.0)
    val["network"]["primary_interface"] = json!("eth0; rm -rf /");
    let parsed = parse_machine_stats(&serde_json::to_vec(&val).unwrap()).unwrap();
    assert_eq!(parsed.cpu.temperature_celsius, None);
    assert_eq!(parsed.power_watts, None);
    assert_eq!(parsed.cpu_core_voltage, None);
    assert_eq!(parsed.network.primary_interface, None);
}

#[test]
fn stats_parse_sanitizes_unknown_gpu_vendor_and_empty_gpu_list() {
    let mut val = sample_stats_json();
    val["gpus"][0]["vendor"] = json!("evil_vendor");
    let parsed = parse_machine_stats(&serde_json::to_vec(&val).unwrap()).unwrap();
    assert_eq!(parsed.gpus.unwrap()[0].vendor.as_deref(), Some(UNKNOWN_GPU_VENDOR));

    val["gpus"] = json!([]);
    let parsed2 = parse_machine_stats(&serde_json::to_vec(&val).unwrap()).unwrap();
    assert!(parsed2.gpus.is_none());
}

#[test]
fn stats_parse_lossy_power_wrong_type_does_not_fail() {
    let mut val = sample_stats_json();
    val["power_watts"] = json!("not-a-number");
    let parsed = parse_machine_stats(&serde_json::to_vec(&val).unwrap()).unwrap();
    assert_eq!(parsed.power_watts, None);
}

// ── 2. Monitor: History Ring Buffer ───────────────────────────────────────────

#[test]
fn history_skips_measuring_true() {
    let mut val = sample_stats_json();
    val["measuring"] = json!(true);
    let stats = parse_machine_stats(&serde_json::to_vec(&val).unwrap()).unwrap();
    assert!(HistoryPoint::from_stats(&stats, NOW).is_none());
}

#[test]
fn history_prefers_primary_nic_speeds() {
    let stats = parse_machine_stats(&serde_json::to_vec(&sample_stats_json()).unwrap()).unwrap();
    let pt = HistoryPoint::from_stats(&stats, NOW).expect("point");
    assert_eq!(pt.net_in_bps, Some(400.0));
    assert_eq!(pt.net_out_bps, Some(200.0));
}

#[test]
fn history_ring_buffer_caps_at_360_points() {
    let stats = parse_machine_stats(&serde_json::to_vec(&sample_stats_json()).unwrap()).unwrap();
    let history = StatsHistory::new(10);
    for i in 0..(MAX_HISTORY_POINTS as i64 + 25) {
        let pt = HistoryPoint::from_stats(&stats, NOW + i * 10).unwrap();
        history.record("m1", pt);
    }
    let pts = history.points("m1", 360);
    assert_eq!(pts.len(), MAX_HISTORY_POINTS);
    assert_eq!(pts.first().unwrap().t, NOW + 25 * 10);
}

#[test]
fn history_stagger_is_deterministic_and_bounded() {
    let a = stagger_offset_ms("mac-studio-1", 10);
    let b = stagger_offset_ms("mac-studio-1", 10);
    assert_eq!(a, b);
    assert!(a < 10_000);
}

// ── 3. Office: SNMP BER & v2c Codec + Counter Delta ───────────────────────────

#[test]
fn ber_integer_roundtrip() {
    for &n in &[0, 1, -1, 127, 128, -128, 65535, 1_000_000] {
        let enc = encode_integer(n);
        let (tlv, rest) = decode_tlv(&enc).unwrap();
        assert!(rest.is_empty());
        assert_eq!(decode_integer(tlv.value).unwrap(), n);
    }
}

#[test]
fn ber_uint_roundtrip_counter32_and_counter64() {
    let c32 = encode_uint(TAG_COUNTER32, 0xFFFF_FFFF);
    let (tlv, _) = decode_tlv(&c32).unwrap();
    assert_eq!(tlv.tag, TAG_COUNTER32);
    assert_eq!(decode_uint(tlv.value).unwrap(), 0xFFFF_FFFF);

    let big: u64 = 0x1234_5678_9ABC_DEF0;
    let c64 = encode_uint(TAG_COUNTER64, big);
    let (tlv64, _) = decode_tlv(&c64).unwrap();
    assert_eq!(tlv64.tag, TAG_COUNTER64);
    assert_eq!(decode_uint(tlv64.value).unwrap(), big);
}

#[test]
fn ber_oid_roundtrip() {
    let oid = instance_oid(OID_IF_HC_IN_OCTETS, 1001);
    let enc = encode_oid(&oid).unwrap();
    let (tlv, rest) = decode_tlv(&enc).unwrap();
    assert!(rest.is_empty());
    assert_eq!(decode_oid(tlv.value).unwrap(), oid);
}

#[test]
fn snmp_v2c_get_request_and_response_roundtrip() {
    let oid = instance_oid(OID_IF_HC_IN_OCTETS, 1);
    let req = encode_get_request("public", 42, &[oid.clone()]).unwrap();
    assert!(!req.is_empty());

    let resp_bytes = encode_get_response(
        "public",
        42,
        0,
        &[VarBind { oid: oid.clone(), value: SnmpValue::Counter64(987_654_321) }],
    )
    .unwrap();
    let decoded = decode_response(&resp_bytes).unwrap();
    assert_eq!(decoded.request_id, 42);
    assert_eq!(decoded.error_status, 0);
    assert_eq!(decoded.varbinds.len(), 1);
    assert_eq!(decoded.varbinds[0].oid, oid);
    assert_eq!(decoded.varbinds[0].value, SnmpValue::Counter64(987_654_321));
}

#[test]
fn office_counter_delta_handles_32bit_wrap() {
    let prev = OfficeCounter { value: COUNTER32_MODULUS - 100, wide: false };
    let now = OfficeCounter { value: 250, wide: false };
    assert_eq!(counter_delta_bytes(Some(prev), now), Some(350));
}

#[test]
fn office_counter_delta_drops_64bit_reset() {
    let prev = OfficeCounter { value: 10_000, wide: true };
    let now = OfficeCounter { value: 500, wide: true };
    assert_eq!(counter_delta_bytes(Some(prev), now), None);
}

#[test]
fn office_counter_delta_drops_spike_over_40gbps() {
    let prev = OfficeCounter { value: 1000, wide: true };
    let now = OfficeCounter { value: 1000 + MAX_BYTES_PER_INTERVAL + 1, wide: true };
    assert_eq!(counter_delta_bytes(Some(prev), now), None);
}

#[test]
fn office_error_phrases_are_fixed_and_never_leak() {
    assert_eq!(error_phrase(&SnmpError::Timeout), PHRASE_TIMEOUT);
    assert_eq!(error_phrase(&SnmpError::AgentError(5)), PHRASE_REFUSED);
    assert_eq!(error_phrase(&SnmpError::Malformed), PHRASE_UNEXPECTED);
}

// ── 4. Storage: Tree Validation & Sanitization ────────────────────────────────

fn node(parent: i64, name: &str, node_type: &str) -> StorageNode {
    StorageNode {
        parent,
        name: name.to_owned(),
        node_type: node_type.to_owned(),
        bytes: 100,
        files: 1,
        items: 1,
        kind: "code".to_owned(),
        reclaim: None,
        modified: None,
    }
}

#[test]
fn storage_tree_validates_good_topology() {
    let nodes = vec![
        node(-1, "/", "dir"),
        node(0, "Users", "dir"),
        node(1, "main.rs", "file"),
    ];
    assert!(validate_tree(&nodes));
}

#[test]
fn storage_tree_rejects_bad_root_parent_or_file_parent() {
    assert!(!validate_tree(&[]));
    assert!(!validate_tree(&[node(0, "/", "dir")]));
    let bad_parent = vec![
        node(-1, "/", "dir"),
        node(0, "a.txt", "file"),
        node(1, "child.txt", "file"), // parent 1 is a file, not dir
    ];
    assert!(!validate_tree(&bad_parent));
}

#[test]
fn storage_parse_rejects_oversized_and_sanitizes_unknown_kind() {
    let big = vec![b' '; MAX_STORAGE_BYTES + 1];
    assert_eq!(parse_storage_payload(&big), Err(StorageParseError::TooBig));

    let payload = json!({
        "state": "ready",
        "map": {
            "root": "/",
            "finished_at": "2026-12-06T20:00:00Z",
            "seconds": 1.5,
            "entries": 2,
            "unreadable": 0,
            "disk": { "total_bytes": 1000, "used_bytes": 400, "free_bytes": 600 },
            "nodes": [
                { "parent": -1, "name": "/", "type": "dir", "bytes": 400, "files": 1, "items": 1, "kind": "future_kind" },
                { "parent": 0, "name": "f", "type": "file", "bytes": 400, "files": 1, "items": 1, "kind": "code", "reclaim": "bogus" }
            ]
        }
    });
    let parsed = parse_storage_payload(&serde_json::to_vec(&payload).unwrap()).unwrap();
    let map = parsed.map.unwrap();
    assert_eq!(map.nodes[0].kind, "other");
    assert_eq!(map.nodes[1].reclaim, None);
}

// ── 5. HTTP Routes: Monitor, Office, Storage, Security ────────────────────────

#[tokio::test]
async fn monitor_routes_validate_queries_and_404_unknown_machine() {
    let app = TestApp::new();
    let (status, _) = app.get("/api/machines/no-such-machine/stats?processes=2").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, _) = app.get("/api/machines/no-such-machine/stats?processes=0").await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, _) = app.get("/api/machines/no-such-machine/stats/history?points=0").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, _) = app.get("/api/machines/no-such-machine/latency?range=bad").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, body) = app.get("/api/network/usage?range=today").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["range"], "today");
    assert_eq!(body["offset_minutes"], 420);

    let (status, body) = app.get("/api/network/usage/daily?days=7").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["days"], 7);
}

#[tokio::test]
async fn office_routes_return_not_configured_cleanly() {
    let app = TestApp::new();
    let (status, body) = app.get("/api/office/bandwidth?range=today").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["configured"], false);
    assert_eq!(body["state"], "not_configured");

    let (status, body) = app.get("/api/office/bandwidth/daily?days=7").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["days"].is_array());

    let (status, body) = app.get("/api/office/bandwidth/interfaces").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["configured"], false);
}

#[tokio::test]
async fn storage_routes_return_404_for_unknown_machine() {
    let app = TestApp::new();
    let (status, _) = app.get("/api/machines/unknown-box/storage").await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, _) = app.post("/api/machines/unknown-box/storage/scan").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn security_routes_overview_events_and_ban_status() {
    let app = TestApp::new();
    let pull = SecurityPull {
        cursor: "c1".into(),
        reset: false,
        events: vec![SecurityHelperEvent {
            time: NOW - 60,
            event_type: SecurityEventType::FailedLogin,
            user: Some("root".into()),
            address: Some("203.0.113.5".into()),
            method: Some("password".into()),
            count: 3,
            until: None,
            detail: Some("invalid password".into()),
        }],
        baseline: SecurityBaseline::unknown(),
        received: 1,
        dropped: 0,
    };
    app.state.security.store().record_page(&pull, "box-1", NOW).expect("record page");

    let (status, overview) = app.get("/api/security/overview?range=24h").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(overview["range"], "24h");

    let (status, events) = app.get("/api/security/events?range=24h&machine=box-1&page=1&page_size=20").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(events["total"], 1);

    let (status, _) = app.get("/api/security/ban-status?machine=box-1").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, ban) = app.get("/api/security/ban-status?machine=box-1&address=203.0.113.5").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ban["banned"], false);
    assert_eq!(ban["reachable"], false);
}
