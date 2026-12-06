//! Comprehensive unit + router integration tests for `metaservice-agent-macos`.

use std::path::Path;
use std::sync::Arc;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tempfile::{NamedTempFile, TempDir};
use tower::ServiceExt;

use metaservice_agent_macos::apfs_storage::{
    guarded_read_dir, needs_tcc_guard, scan_storage_root, DarwinStorageMountPlan, TCC_GUARD_TIMEOUT,
};
use metaservice_agent_macos::apple_container::{
    AppleContainerEngine, ContainerEngine, SimulatedEngine, STOP_SIGNAL, STOP_TIMEOUT_SECONDS,
};
use metaservice_agent_macos::autostart::AutostartPlist;
use metaservice_agent_macos::budget::{normalize_os_available_disk, SpaceBudget};
use metaservice_agent_macos::config::{
    parse_cli_args, AutostartAction, CliCommand, DEFAULT_LISTEN_ADDR,
};
use metaservice_agent_macos::darwin_stats::{
    calculate_memory, parse_powermetrics_soc, parse_smc_wall_telemetry, VmPageCounts,
};
use metaservice_agent_macos::http::{build_router, AppState};
use metaservice_agent_macos::ledger::CommandLedger;
use metaservice_agent_macos::models::CreateWorkloadRequest;
use metaservice_agent_macos::security::{PfBan, SshFileTailSource, PF_TABLE_NAME};
use metaservice_agent_macos::self_update::{
    render_swap_script, validate_macos_update_binary, MACHO_64_MAGIC_BE,
};
use metaservice_agent_macos::state_files::StateFiles;

const TEST_TOKEN: &str = "test-bearer-token-0123456789abcdef";

fn make_test_app() -> (axum::Router, TempDir, NamedTempFile) {
    let dir = TempDir::new().expect("tempdir");
    let log = NamedTempFile::new().expect("templog");
    let sf = StateFiles::new(dir.path().to_path_buf());
    sf.ensure_layout().expect("layout");
    let engine = Arc::new(SimulatedEngine::new());
    let state = AppState::new(
        engine,
        sf,
        TEST_TOKEN.to_string(),
        log.path().to_path_buf(),
    );
    (build_router(state), dir, log)
}

async fn send_req(
    app: &axum::Router,
    method: &str,
    uri: &str,
    auth: bool,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if auth {
        builder = builder.header("authorization", format!("Bearer {TEST_TOKEN}"));
    }
    let req = match body {
        Some(v) => builder
            .header("content-type", "application/json")
            .body(Body::from(v.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let parsed = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    (status, parsed)
}

#[test]
fn cli_parses_all_verbs() {
    let r = parse_cli_args(&["run".into(), "--listen".into(), "0.0.0.0:9000".into()]).unwrap();
    assert!(matches!(r, CliCommand::Run(c) if c.listen == "0.0.0.0:9000"));

    let e = parse_cli_args(&[
        "enroll".into(),
        "--parent".into(),
        "https://meta.ruvio.site".into(),
        "--token".into(),
        "tok".into(),
    ])
    .unwrap();
    assert!(matches!(e, CliCommand::Enroll(_)));

    let a = parse_cli_args(&["autostart".into(), "on".into(), "--box".into(), "/tmp/b".into()])
        .unwrap();
    assert!(matches!(
        a,
        CliCommand::Autostart {
            action: AutostartAction::On,
            box_dir: Some(_)
        }
    ));

    let s = parse_cli_args(&["security-dump".into()]).unwrap();
    assert!(matches!(s, CliCommand::SecurityDump { .. }));

    let x = parse_cli_args(&["--export-rootfs".into(), "a.ext4".into(), "a.tar".into()]).unwrap();
    assert!(matches!(x, CliCommand::ExportRootfs { .. }));
}

#[test]
fn cli_rejects_invalid_commands_and_missing_flags() {
    assert!(parse_cli_args(&["bogus".into()]).is_err());
    assert!(parse_cli_args(&["enroll".into()]).is_err());
    assert!(parse_cli_args(&["autostart".into(), "invalid".into()]).is_err());
    assert!(parse_cli_args(&["--export-rootfs".into(), "only-one".into()]).is_err());
}

#[test]
fn state_files_layout_tokens_and_json() {
    let dir = TempDir::new().unwrap();
    let sf = StateFiles::new(dir.path().to_path_buf());
    sf.ensure_layout().unwrap();
    assert!(sf.backups_dir().exists());

    sf.write_pid().unwrap();
    assert!(sf.pid_path().exists());

    let t1 = sf.read_or_create_token(&sf.agent_token_path()).unwrap();
    let t2 = sf.read_or_create_token(&sf.agent_token_path()).unwrap();
    assert_eq!(t1, t2);
    assert_eq!(t1.len(), 64);

    sf.write_json(&sf.agent_json_path(), &json!({"ok": true}))
        .unwrap();
    let val: Value = sf.read_json(&sf.agent_json_path()).unwrap();
    assert_eq!(val["ok"], true);
}

#[test]
fn command_ledger_idempotent_begin_and_finish() {
    let mut ledger = CommandLedger::default();
    let r1 = ledger.begin("c1".into(), "create", Some("w1".into()));
    let r2 = ledger.begin("c1".into(), "create", Some("w1".into()));
    assert_eq!(r1.created_at, r2.created_at);
    assert_eq!(r1.status, "running");

    let done = ledger.finish("c1", "succeeded", Some("ok".into())).unwrap();
    assert_eq!(done.status, "succeeded");
    assert_eq!(ledger.get("c1").unwrap().message.as_deref(), Some("ok"));
}

#[test]
fn space_budget_handles_non_finite_and_zero_os_disk() {
    assert!(normalize_os_available_disk(0.0).is_none());
    assert!(normalize_os_available_disk(-5.0).is_none());
    assert!(normalize_os_available_disk(f64::NAN).is_none());
    assert!(normalize_os_available_disk(f64::INFINITY).is_none());
    assert_eq!(normalize_os_available_disk(42.0), Some(42.0));

    let b = SpaceBudget::new(32.0, 200.0, f64::NAN, 4.0, 10.0);
    let s = b.summary();
    assert_eq!(s.reserved_ram_gb, 8.0);
    assert_eq!(s.allocatable_ram_gb, 20.0);
    // 20% of 200 = 40 + 20 margin = 60 -> 140 - 10 = 130
    assert_eq!(s.allocatable_disk_gb, 130.0);
}

#[test]
fn memory_calc_saturates_cleanly() {
    let m = calculate_memory(VmPageCounts {
        page_size: 4096,
        total_bytes: 1000,
        free_pages: 10,
        inactive_pages: 10,
        speculative_pages: 0,
        purgeable_pages: 0,
        external_pages: 0,
    });
    assert_eq!(m.used_bytes, 0);
}

#[test]
fn smc_and_powermetrics_edge_cases() {
    assert!(parse_smc_wall_telemetry("no telemetry here").is_none());
    assert!(parse_smc_wall_telemetry(r#""SystemVoltageIn" = -100"#).is_none());
    assert!(parse_powermetrics_soc("empty output").is_none());
}

#[test]
fn apple_container_cli_args_match_contract() {
    let req = CreateWorkloadRequest {
        name: "box-1".into(),
        image: "ubuntu:24.04".into(),
        cpu_cores: 4,
        memory_mb: 4096,
        disk_gb: 30,
        command_id: None,
    };
    let run_args = AppleContainerEngine::build_run_args(&req);
    assert_eq!(run_args[0], "run");
    assert!(run_args.contains(&"--detach".to_string()));
    assert!(run_args.contains(&"4096m".to_string()));

    let stop_args = AppleContainerEngine::build_stop_args("box-1");
    assert!(stop_args.contains(&STOP_SIGNAL.to_string()));
    assert!(stop_args.contains(&STOP_TIMEOUT_SECONDS.to_string()));

    let eng = AppleContainerEngine::new("/usr/local/bin/container".into());
    let exec = eng.exec_args("box-1", &["/bin/sh".into()]);
    assert_eq!(exec, vec!["/usr/local/bin/container", "exec", "-it", "box-1", "/bin/sh"]);
}

#[test]
fn simulated_engine_full_lifecycle() {
    let eng = SimulatedEngine::new();
    assert_eq!(eng.engine_name(), "simulated");
    assert!(eng.system_status().unwrap().contains("simulated"));
    eng.system_start().unwrap();

    let req = CreateWorkloadRequest {
        name: "sim-1".into(),
        image: "alpine:3.20".into(),
        cpu_cores: 2,
        memory_mb: 1024,
        disk_gb: 10,
        command_id: None,
    };
    let w = eng.create(&req).unwrap();
    assert_eq!(w.status, "running");
    assert!(eng.create(&req).is_err());

    let stopped = eng.stop("sim-1").unwrap();
    assert_eq!(stopped.status, "stopped");

    let started = eng.start("sim-1").unwrap();
    assert_eq!(started.status, "running");

    let tmp = NamedTempFile::new().unwrap();
    eng.export("sim-1", tmp.path()).unwrap();
    assert!(std::fs::read(tmp.path()).unwrap().starts_with(b"simulated"));

    eng.delete("sim-1").unwrap();
    assert!(eng.list().unwrap().is_empty());
}

#[test]
fn apfs_storage_scan_and_mount_plan() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("a.bin"), vec![0u8; 1024]).unwrap();
    let scan = scan_storage_root(dir.path(), 2);
    assert_eq!(scan.total_bytes, 1024);
    assert_eq!(scan.entries.len(), 1);

    let plan = DarwinStorageMountPlan::for_darwin(1, Some(2));
    assert!(!plan.should_descend(Path::new("/System/Volumes/Data"), 2));
    assert!(needs_tcc_guard(Path::new("/Users/kurnia/Desktop")));
    assert!(guarded_read_dir(dir.path(), TCC_GUARD_TIMEOUT).is_ok());
}

#[test]
fn pf_ban_pfctl_args_and_ssh_cursor_format() {
    let args = PfBan::pfctl_add_args("203.0.113.5");
    assert!(args.contains(&PF_TABLE_NAME.to_string()));
    assert!(args.contains(&"203.0.113.5".to_string()));
    assert_eq!(SshFileTailSource::format_cursor(128), "m1.128");
    assert_eq!(SshFileTailSource::parse_cursor(Some("m1.128")), 128);
    assert_eq!(SshFileTailSource::parse_cursor(Some("bad")), 0);
}

#[test]
fn autostart_plist_and_swap_script_helpers() {
    let p = AutostartPlist::build(
        Path::new("/opt/bin/agent"),
        Path::new("/var/lib/agent"),
        DEFAULT_LISTEN_ADDR,
    );
    assert!(p.run_at_load);
    assert!(p.keep_alive);

    let script = render_swap_script(
        501,
        Path::new("/tmp/a.plist"),
        Path::new("/tmp/cur"),
        Path::new("/tmp/new"),
    );
    assert!(script.contains("bootout"));
    assert!(script.contains("bootstrap"));
    assert!(!script.contains("kickstart"));
}

#[tokio::test]
async fn http_health_is_public_and_facts_requires_auth() {
    let (app, _dir, _log) = make_test_app();
    let (st, body) = send_req(&app, "GET", "/v1/health", false, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["status"], "ok");
    assert_eq!(body["contractVersion"], "1.3.0");
    assert_eq!(body["platform"], "macos");

    let (st_unauth, _) = send_req(&app, "GET", "/v1/facts", false, None).await;
    assert_eq!(st_unauth, StatusCode::UNAUTHORIZED);

    let (st_ok, facts) = send_req(&app, "GET", "/v1/facts", true, None).await;
    assert_eq!(st_ok, StatusCode::OK);
    assert_eq!(facts["platform"], "macos");
}

#[tokio::test]
async fn http_stats_images_ssh_and_external_services() {
    let (app, _dir, _log) = make_test_app();
    let (st, stats) = send_req(&app, "GET", "/v1/stats", true, None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(stats["timestamp"].is_string());

    let (st_img, imgs) = send_req(&app, "GET", "/v1/images", true, None).await;
    assert_eq!(st_img, StatusCode::OK);
    assert!(imgs.as_array().unwrap().len() >= 3);

    let (st_ssh, _) = send_req(&app, "GET", "/v1/ssh-identities", true, None).await;
    assert_eq!(st_ssh, StatusCode::OK);

    let (st_ext, _) = send_req(&app, "GET", "/v1/external-services", true, None).await;
    assert_eq!(st_ext, StatusCode::OK);

    let (st_ext1, _) = send_req(&app, "GET", "/v1/external-services/missing", true, None).await;
    assert_eq!(st_ext1, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn http_workload_crud_and_command_ledger() {
    let (app, _dir, _log) = make_test_app();
    let payload = json!({
        "name": "vm-alpha",
        "image": "ubuntu:24.04",
        "cpuCores": 2,
        "memoryMb": 2048,
        "diskGb": 20,
        "commandId": "cmd-alpha-1"
    });
    let (st, created) = send_req(&app, "POST", "/v1/workloads", true, Some(payload)).await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(created["name"], "vm-alpha");

    let (st_cmd, cmd) = send_req(&app, "GET", "/v1/commands/cmd-alpha-1", true, None).await;
    assert_eq!(st_cmd, StatusCode::OK);
    assert_eq!(cmd["status"], "succeeded");

    let (st_list, list) = send_req(&app, "GET", "/v1/workloads", true, None).await;
    assert_eq!(st_list, StatusCode::OK);
    assert_eq!(list.as_array().unwrap().len(), 1);

    let (st_stop, stopped) = send_req(&app, "POST", "/v1/workloads/vm-alpha/stop", true, None).await;
    assert_eq!(st_stop, StatusCode::OK);
    assert_eq!(stopped["status"], "stopped");

    let (st_start, started) = send_req(&app, "POST", "/v1/workloads/vm-alpha/start", true, None).await;
    assert_eq!(st_start, StatusCode::OK);
    assert_eq!(started["status"], "running");

    let (st_del, _) = send_req(&app, "DELETE", "/v1/workloads/vm-alpha", true, None).await;
    assert_eq!(st_del, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn http_storage_scan_and_leave() {
    let (app, _dir, _log) = make_test_app();
    let (st1, _) = send_req(&app, "GET", "/v1/storage", true, None).await;
    assert_eq!(st1, StatusCode::OK);

    let (st2, _) = send_req(&app, "POST", "/v1/storage/scan", true, None).await;
    assert_eq!(st2, StatusCode::OK);

    let (st3, leave) = send_req(&app, "POST", "/v1/leave", true, None).await;
    assert_eq!(st3, StatusCode::OK);
    assert_eq!(leave["status"], "accepted");
}

#[tokio::test]
async fn http_security_events_and_ban_status() {
    let (app, _dir, log) = make_test_app();
    std::fs::write(
        log.path(),
        "Failed password for root from 198.51.100.7 port 22\n\
         Failed password for root from 198.51.100.7 port 22\n\
         Failed password for root from 198.51.100.7 port 22\n",
    )
    .unwrap();

    let (st, ev) = send_req(&app, "GET", "/v1/security/events", true, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ev["events"].as_array().unwrap().len(), 3);

    let (st_ban, ban) = send_req(
        &app,
        "GET",
        "/v1/security/ban-status?address=198.51.100.7",
        true,
        None,
    )
    .await;
    assert_eq!(st_ban, StatusCode::OK);
    assert_eq!(ban["banned"], true);
    assert_eq!(ban["failureCount"], 3);
}

#[tokio::test]
async fn http_update_validates_macho_binary() {
    let (app, _dir, _log) = make_test_app();
    let bin = NamedTempFile::new().unwrap();
    let mut data = MACHO_64_MAGIC_BE.to_be_bytes().to_vec();
    data.extend_from_slice(b"macos-agent-binary");
    std::fs::write(bin.path(), &data).unwrap();
    let sha = validate_macos_update_binary(bin.path(), &{
        use sha2::{Digest, Sha256};
        hex::encode(Sha256::digest(&data))[..16].to_string()
    })
    .unwrap();

    let (st, resp) = send_req(
        &app,
        "POST",
        "/v1/update",
        true,
        Some(json!({
            "binaryPath": bin.path().display().to_string(),
            "expectedSha256": &sha[..16]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(resp["status"], "validated");
}

#[tokio::test]
async fn http_auth_locks_out_after_ten_bad_attempts() {
    let (app, _dir, _log) = make_test_app();
    for _ in 0..9 {
        let (st, _) = send_req(&app, "GET", "/v1/facts", false, None).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);
    }
    let (st10, _) = send_req(&app, "GET", "/v1/facts", false, None).await;
    assert_eq!(st10, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn http_get_missing_workload_and_command_return_404() {
    let (app, _dir, _log) = make_test_app();
    let (st1, _) = send_req(&app, "GET", "/v1/workloads/nope", true, None).await;
    assert_eq!(st1, StatusCode::NOT_FOUND);

    let (st2, _) = send_req(&app, "GET", "/v1/commands/nope", true, None).await;
    assert_eq!(st2, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn http_update_rejects_invalid_binary_and_short_prefix() {
    let (app, _dir, _log) = make_test_app();
    let (st, _) = send_req(
        &app,
        "POST",
        "/v1/update",
        true,
        Some(json!({
            "binaryPath": "/nonexistent/bin",
            "expectedSha256": "short"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}

#[test]
fn ext4_rejects_invalid_superblock_magic() {
    use metaservice_agent_macos::ext4_export::read_superblock;
    let mut cur = std::io::Cursor::new(vec![0u8; 4096]);
    assert!(read_superblock(&mut cur).is_err());
}

#[test]
fn ssh_tail_handles_missing_log_file_gracefully() {
    let src = SshFileTailSource::new(Path::new("/nonexistent/sshd.log").to_path_buf());
    let (cursor, events) = src.read_since(None).unwrap();
    assert_eq!(cursor, "m1.0");
    assert!(events.is_empty());
}

#[test]
fn budget_rejects_ram_over_allocation() {
    let b = SpaceBudget::new(16.0, 200.0, 100.0, 10.0, 0.0);
    // 16 GB total - 4 GB reserve = 12 GB max - 10 GB allocated = 2 GB left
    assert!(b.check_fit(2.0, 10.0).is_ok());
    assert!(b.check_fit(3.0, 10.0).is_err());
}
