//! Phase 2D Remote SSH runtime tests: HostKeyPins, TunnelPorts, AgentBuilds,
//! SshProcess/RemoteSsh shims, SshHelperUpdater, and RemoteRoutes/RemoteInstallRoutes.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use metaservice_root::agent_client::TunnelRoutes;
use metaservice_root::config::RootConfig;
use metaservice_root::helper_update::service::{HelperUpdateOffer, HelperUpdater, SharedOffers};
use metaservice_root::http::CSRF_HEADER;
use metaservice_root::remote::{
    resolve_ipv4, AgentBuildOffers, AgentBuilds, HostKeyPins, PinStatus, RemoteFailure, SshBins,
    SshHelperUpdater, SshProcess, SshProcessFailure, TunnelPorts,
};
use metaservice_root::server::operator_router;
use metaservice_root::setup_gate::SetupGate;
use metaservice_root::state::{AppState, Services};
use ms_core::{Clock, FixedClock, SecretBox, Throttle};
use root_core::remote::host_keys::HostKeys;
use root_core::remote::ssh_arguments::SshAuth;
use root_store::{Database, Migrations, RemoteMachine, SecurityDatabase};
use serde_json::{json, Value};
use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;
use tower::ServiceExt;

const FAKE_ED25519_BLOB: &str =
    "AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl";
const FAKE_ED25519_BLOB_2: &str =
    "AAAAC3NzaC1lZDI1NTE5AAAAIBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB";

fn write_executable(path: &Path, content: &str) {
    fs::write(path, content).expect("write script");
    fs::set_permissions(path, Permissions::from_mode(0o700)).expect("chmod 700");
}

fn fake_key_line(host: &str) -> String {
    format!("{host} ssh-ed25519 {FAKE_ED25519_BLOB}")
}

fn fake_fingerprint(host: &str) -> String {
    HostKeys::fingerprint_of_key_line(&fake_key_line(host)).expect("fp")
}

struct TestHarness {
    _dir: TempDir,
    state: AppState,
    cookie: String,
    csrf: String,
    bins: SshBins,
}

impl TestHarness {
    fn new(allow_loopback: bool) -> Self {
        let dir = TempDir::new().expect("tempdir");
        let db_path = dir.path().join("root.sqlite3");
        let sec_path = dir.path().join("security.sqlite3");
        let key_path = dir.path().join("secret.key");
        let builds_dir = dir.path().join("builds");
        fs::create_dir_all(&builds_dir).expect("builds dir");

        let db = Database::open(&db_path).expect("db");
        Migrations::migrate(&db).expect("migrate");
        let sec_db = SecurityDatabase::open(&sec_path).expect("sec db");
        let secret_box = SecretBox::load_or_create(&key_path).expect("secret box");
        let clock = Arc::new(FixedClock::new(1_760_000_000.0));

        let mut config = RootConfig::new(db_path.to_string_lossy().into_owned());
        config.remote_allow_loopback = allow_loopback;
        config.agent_builds_directory = Some(builds_dir.to_string_lossy().into_owned());
        config.agent_binary = dir.path().join("nonexistent-agent").to_string_lossy().into_owned();

        // Install fake linux-x86_64 build
        write_executable(&builds_dir.join("metaservice-agent-linux-x86_64"), "#!/bin/sh\necho ok\n");

        // Install fake ssh-keyscan & ssh shims
        let keyscan = dir.path().join("fake-keyscan.sh");
        let ssh = dir.path().join("fake-ssh.sh");
        write_executable(
            &keyscan,
            &format!(
                "#!/bin/sh\nfor last; do host=\"$last\"; done\nprintf '%s ssh-ed25519 {FAKE_ED25519_BLOB}\\n' \"$host\"\n"
            ),
        );
        write_executable(
            &ssh,
            "#!/bin/sh\n\
             case \"$*\" in\n\
               *PreferredAuthentications=none*)\n\
                 echo 'Permission denied (publickey,password).' >&2\n\
                 exit 255\n\
                 ;;\n\
               *)\n\
                 cat >/dev/null\n\
                 printf 'os=Linux\\narch=x86_64\\nuser=luca\\nhost=box1\\nhome=/home/luca\\nversion=Ubuntu 24.04\\nchip=Xeon\\ncpu=8\\nram_mb=16384\\ndisk_free_gb=120\\nkvm=yes\\nvirt=yes\\nqemu=yes\\ntool=incus\\ntool=python3\\ntool=curl\\ntool=tar\\npkg=apt\\nsudo=password\\nport_9101=free\\n'\n\
                 exit 0\n\
                 ;;\n\
             esac\n",
        );

        let bins = SshBins {
            ssh: ssh.to_string_lossy().into_owned(),
            keyscan: keyscan.to_string_lossy().into_owned(),
            ..SshBins::default()
        };

        let gate = SetupGate::prepare(None, true, &config.env_file).expect("gate");
        let services = Services::new_with_ssh_bins(
            config,
            db,
            sec_db,
            secret_box,
            clock.clone(),
            gate,
            bins.clone(),
        );
        let state = Arc::new(services);

        // Seed admin & session
        state.admin.create("admin", "hash").expect("admin");
        let (token, csrf) = state
            .sessions
            .create("admin", clock.now_secs())
            .expect("session");
        let cookie = format!("ms_session={token}");

        Self {
            _dir: dir,
            state,
            cookie,
            csrf,
            bins,
        }
    }

    async fn call(&self, method: Method, uri: &str, body: Option<Value>, authed: bool) -> (StatusCode, Value) {
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header("host", "localhost:9100")
            .header("origin", "http://localhost:9100");
        if authed {
            builder = builder
                .header("cookie", &self.cookie)
                .header(CSRF_HEADER, &self.csrf);
        }
        let req_body = match body {
            Some(v) => {
                builder = builder.header("content-type", "application/json");
                Body::from(serde_json::to_vec(&v).expect("json"))
            }
            None => Body::empty(),
        };
        let req = builder.body(req_body).expect("request");
        let resp = operator_router(self.state.clone())
            .oneshot(req)
            .await
            .expect("response");
        let status = resp.status();
        let bytes = resp.into_body().collect().await.expect("body").to_bytes();
        let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, json)
    }
}

// --- 1. HostKeyPins tests ---

#[test]
fn host_key_pins_new_pin_same_changed_and_forget() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("ssh").join("known_hosts");
    let pins = HostKeyPins::new(&path);

    let line1 = fake_key_line("192.168.1.10");
    let line2 = format!("192.168.1.10 ssh-ed25519 {FAKE_ED25519_BLOB_2}");

    assert_eq!(pins.status(&line1), PinStatus::New);
    pins.pin(&line1).unwrap();
    assert_eq!(pins.status(&line1), PinStatus::Same);
    assert_eq!(pins.status(&line2), PinStatus::Changed);

    let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);

    pins.forget("192.168.1.10").unwrap();
    assert_eq!(pins.status(&line1), PinStatus::New);
    assert_eq!(pins.status(&line2), PinStatus::New);
}

#[test]
fn host_key_pins_rejects_empty_line_as_changed() {
    let dir = TempDir::new().unwrap();
    let pins = HostKeyPins::new(dir.path().join("known_hosts"));
    assert_eq!(pins.status(""), PinStatus::Changed);
}

#[test]
fn resolve_ipv4_handles_literal_and_localhost() {
    assert_eq!(resolve_ipv4("10.20.30.40").as_deref(), Some("10.20.30.40"));
    assert_eq!(resolve_ipv4("127.0.0.1").as_deref(), Some("127.0.0.1"));
}

// --- 2. TunnelPorts tests ---

#[test]
fn tunnel_ports_lifecycle_matches_tunnel_routes_contract() {
    let ports = TunnelPorts::new();
    assert_eq!(ports.route("mini"), None);

    ports.expect("mini");
    assert_eq!(ports.route("mini"), Some(None));

    ports.open("mini", 41234);
    assert_eq!(ports.route("mini"), Some(Some(41234)));

    ports.close("mini");
    assert_eq!(ports.route("mini"), Some(None));

    ports.forget("mini");
    assert_eq!(ports.route("mini"), None);
}

#[test]
fn tunnel_ports_expect_does_not_clobber_open_port() {
    let ports = TunnelPorts::new();
    ports.open("studio", 50001);
    ports.expect("studio");
    assert_eq!(ports.route("studio"), Some(Some(50001)));
}

// --- 3. AgentBuilds & AgentBuildOffers tests ---

#[test]
fn agent_builds_discovers_only_executable_prefixed_binaries() {
    let dir = TempDir::new().unwrap();
    let builds = dir.path().join("builds");
    fs::create_dir_all(&builds).unwrap();

    write_executable(&builds.join("metaservice-agent-linux-x86_64"), "#!/bin/sh\n");
    write_executable(&builds.join("metaservice-agent-linux-arm64"), "#!/bin/sh\n");
    write_executable(&builds.join("metaservice-agent-darwin-arm64"), "#!/bin/sh\n");
    fs::write(builds.join("metaservice-agent-not-exec"), "data").unwrap();
    write_executable(&builds.join("other-binary"), "#!/bin/sh\n");

    let mut cfg = RootConfig::new(dir.path().join("root.sqlite3").to_string_lossy().into_owned());
    cfg.agent_binary = dir.path().join("missing").to_string_lossy().into_owned();
    cfg.agent_builds_directory = Some(builds.to_string_lossy().into_owned());

    let found = AgentBuilds::available_for(&cfg, "darwin-arm64");
    assert_eq!(found.len(), 3);
    assert!(found.contains_key("linux-x86_64"));
    assert!(found.contains_key("linux-arm64"));
    assert!(found.contains_key("darwin-arm64"));
}

#[test]
fn agent_build_offers_maps_darwin_to_macos_with_valid_sha256() {
    let dir = TempDir::new().unwrap();
    let builds = dir.path().join("builds");
    fs::create_dir_all(&builds).unwrap();
    write_executable(&builds.join("metaservice-agent-darwin-arm64"), "#!/bin/sh\necho hi\n");

    let mut cfg = RootConfig::new(dir.path().join("root.sqlite3").to_string_lossy().into_owned());
    cfg.agent_binary = dir.path().join("missing").to_string_lossy().into_owned();
    cfg.agent_builds_directory = Some(builds.to_string_lossy().into_owned());

    let offers = AgentBuildOffers::new(cfg).offers();
    let offer = offers.get("macos-arm64").expect("macos-arm64 offer");
    assert_eq!(offer.build.len(), 64);
    assert!(offer.build.chars().all(|c| c.is_ascii_hexdigit()));
}

// --- 4. SshProcess tests ---

#[tokio::test]
async fn ssh_process_missing_executable_returns_missing() {
    let res = SshProcess::run("/nonexistent/bin/nope", &[], None, &[], Duration::from_secs(2), None).await;
    assert_eq!(res.unwrap_err(), SshProcessFailure::Missing);
}

#[tokio::test]
async fn ssh_process_captures_stdout_stderr_and_stdin() {
    let dir = TempDir::new().unwrap();
    let script = dir.path().join("echo.sh");
    write_executable(&script, "#!/bin/sh\ncat\necho errline >&2\n");
    let res = SshProcess::run(
        script.to_str().unwrap(),
        &[],
        Some(b"hello-stdin"),
        &[],
        Duration::from_secs(5),
        None,
    )
    .await
    .unwrap();
    assert_eq!(res.status, 0);
    assert_eq!(res.output, "hello-stdin");
    assert!(res.errors.contains("errline"));
}

#[tokio::test]
async fn ssh_process_enforces_timeout() {
    let dir = TempDir::new().unwrap();
    let script = dir.path().join("slow.sh");
    write_executable(&script, "#!/bin/sh\nsleep 5\n");
    let res = SshProcess::run(
        script.to_str().unwrap(),
        &[],
        None,
        &[],
        Duration::from_millis(150),
        None,
    )
    .await;
    assert_eq!(res.unwrap_err(), SshProcessFailure::TimedOut);
}

#[tokio::test]
async fn ssh_process_enforces_output_limit() {
    let dir = TempDir::new().unwrap();
    let script = dir.path().join("big.sh");
    write_executable(&script, "#!/bin/sh\nprintf '0123456789abcdef'\n");
    let res = SshProcess::run(
        script.to_str().unwrap(),
        &[],
        None,
        &[],
        Duration::from_secs(5),
        Some(8),
    )
    .await;
    assert_eq!(res.unwrap_err(), SshProcessFailure::TooMuchOutput);
}

// --- 5. RemoteFailure mapping tests ---

#[test]
fn remote_failure_api_codes_match_contract() {
    assert_eq!(RemoteFailure::HostKeyChanged.api().status, StatusCode::CONFLICT);
    assert_eq!(RemoteFailure::HostKeyChanged.api().code, "remote_host_key_changed");
    assert_eq!(RemoteFailure::FingerprintMismatch.api().status, StatusCode::CONFLICT);
    assert_eq!(RemoteFailure::FingerprintMismatch.api().code, "remote_fingerprint_mismatch");
    assert_eq!(RemoteFailure::NotAllowed.api().status, StatusCode::BAD_REQUEST);
    assert_eq!(RemoteFailure::TooManyTries.api().status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(RemoteFailure::TimedOut.api().status, StatusCode::GATEWAY_TIMEOUT);
    assert_eq!(RemoteFailure::MachineExists.api().status, StatusCode::CONFLICT);
    assert_eq!(RemoteFailure::InstallRunning.api().status, StatusCode::CONFLICT);
    assert_eq!(RemoteFailure::NotRemote.api().status, StatusCode::NOT_FOUND);
}

#[test]
fn remote_failure_from_ssh_distinguishes_password_vs_key_refusal() {
    let err = "Permission denied (publickey).";
    let pw = RemoteFailure::from_ssh(err, 255, Some(&SshAuth::Password));
    assert!(matches!(pw, RemoteFailure::PasswordNotAccepted));
    let key = RemoteFailure::from_ssh(err, 255, Some(&SshAuth::Key { path: "/tmp/k.pub".into() }));
    assert!(matches!(key, RemoteFailure::KeyNotAccepted));
}

// --- 6. RemoteSsh key & askpass tests ---

#[tokio::test]
async fn remote_ssh_creates_askpass_0700_and_persists_parent_and_machine_keys() {
    let h = TestHarness::new(true);
    let pk1 = h.state.remote_ssh.parent_key().unwrap();
    let pk2 = h.state.remote_ssh.parent_key().unwrap();
    assert_eq!(pk1.public_key, pk2.public_key);
    assert!(pk1.public_key.starts_with("ssh-ed25519 "));

    let mk = h.state.remote_ssh.machine_key("mini").unwrap();
    assert_eq!(mk.name, "machine:mini");
    h.state.remote_ssh.machine_key_remove("mini").await.unwrap();
    assert!(h.state.remote_ssh.keys.get("machine:mini").unwrap().is_none());

    let creds = h
        .state
        .remote_ssh
        .credentials(&root_core::remote::remote_requests::Login::Password("pw".into()))
        .await
        .unwrap();
    let askpass = creds
        .environment
        .iter()
        .find(|(k, _)| k == "SSH_ASKPASS")
        .map(|(_, v)| PathBuf::from(v))
        .expect("SSH_ASKPASS");
    let mode = fs::metadata(&askpass).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o700);
}

// --- 7. SshHelperUpdater test ---

#[tokio::test]
async fn ssh_helper_updater_replaces_binary_over_ssh_shim() {
    let h = TestHarness::new(true);
    let dir = TempDir::new().unwrap();
    let fake_ssh = dir.path().join("update-ssh.sh");
    write_executable(
        &fake_ssh,
        "#!/bin/sh\ncat >/dev/null\nprintf 'ms-code: updated\\n'\nexit 0\n",
    );
    let fake_agent = dir.path().join("fake-agent.sh");
    write_executable(
        &fake_agent,
        "#!/bin/sh\nwhile [ $# -gt 0 ]; do if [ \"$1\" = \"-a\" ]; then touch \"$2\"; fi; shift; done\nsleep 10\n",
    );
    let fake_add = dir.path().join("fake-add.sh");
    write_executable(&fake_add, "#!/bin/sh\ncat >/dev/null\nexit 0\n");

    let bins = SshBins {
        ssh: fake_ssh.to_string_lossy().into_owned(),
        keyscan: h.bins.keyscan.clone(),
        agent: fake_agent.to_string_lossy().into_owned(),
        add: fake_add.to_string_lossy().into_owned(),
    };
    let remote_ssh = Arc::new(metaservice_root::remote::RemoteSsh::with_bins(
        h.state.config.clone(),
        h.state.clock.clone(),
        h.state.remote_ssh.keys.clone(),
        h.state.secret_box.clone(),
        Throttle::with_clock(h.state.clock.clone()),
        bins,
    ));
    let key = remote_ssh.machine_key("node1").unwrap();
    let record = RemoteMachine {
        machine: "node1".into(),
        host: "127.0.0.1".into(),
        ssh_port: 22,
        ssh_user: "luca".into(),
        fingerprint: fake_fingerprint("127.0.0.1"),
        level: "folder".into(),
        box_dir: "/home/luca/metaservice-box".into(),
        ssh_directory: "/home/luca/.ssh".into(),
        agent_port: 9101,
        engine: "incus".into(),
        key_name: Some(key.name),
        key_file: None,
        key_marker: None,
        key_file_created: false,
        ssh_dir_created: false,
    };
    let bin_file = dir.path().join("new-agent");
    fs::write(&bin_file, b"binary").unwrap();
    let offer = HelperUpdateOffer {
        build: "a".repeat(64),
        path: bin_file,
    };
    let updater = SshHelperUpdater::new(remote_ssh.clone());
    let (res, code) = updater.replace_over_ssh(&record, &offer).await.unwrap();
    assert_eq!(code, "updated");
    assert_eq!(res.result, "updated");
    remote_ssh.stop();
}

// --- 8. Router tests ---

#[tokio::test]
async fn route_get_key_requires_auth_and_returns_ed25519_public_key() {
    let h = TestHarness::new(true);
    let (unauth, _) = h.call(Method::GET, "/api/remote/key", None, false).await;
    assert_eq!(unauth, StatusCode::UNAUTHORIZED);

    let (status, json) = h.call(Method::GET, "/api/remote/key", None, true).await;
    assert_eq!(status, StatusCode::OK);
    assert!(json["publicKey"].as_str().unwrap().starts_with("ssh-ed25519 "));
}

#[tokio::test]
async fn route_probe_refuses_loopback_when_disabled() {
    let h = TestHarness::new(false);
    let (status, json) = h
        .call(
            Method::POST,
            "/api/remote/probe",
            Some(json!({ "host": "127.0.0.1" })),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(json["error"]["code"], "remote_not_allowed");
}

#[tokio::test]
async fn route_probe_succeeds_and_detects_changed_host_key() {
    let h = TestHarness::new(true);
    let (status, json) = h
        .call(
            Method::POST,
            "/api/remote/probe",
            Some(json!({ "host": "127.0.0.1" })),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["host"], "127.0.0.1");
    assert_eq!(json["address"], "127.0.0.1");
    assert_eq!(json["keyType"], "ssh-ed25519");
    assert_eq!(json["trusted"], false);
    assert_eq!(json["fingerprint"], fake_fingerprint("127.0.0.1"));

    // Pin a different key for 127.0.0.1 -> probe must return 409 remote_host_key_changed
    let other = format!("127.0.0.1 ssh-ed25519 {FAKE_ED25519_BLOB_2}");
    h.state.remote_ssh.pins.pin(&other).unwrap();
    let (conflict, err_json) = h
        .call(
            Method::POST,
            "/api/remote/probe",
            Some(json!({ "host": "127.0.0.1" })),
            true,
        )
        .await;
    assert_eq!(conflict, StatusCode::CONFLICT);
    assert_eq!(err_json["error"]["code"], "remote_host_key_changed");
}

#[tokio::test]
async fn route_verify_pins_key_and_returns_facts_and_requirements() {
    let h = TestHarness::new(true);
    let fp = fake_fingerprint("127.0.0.1");
    let (status, json) = h
        .call(
            Method::POST,
            "/api/remote/verify",
            Some(json!({
                "host": "127.0.0.1",
                "user": "luca",
                "fingerprint": fp,
                "password": "secret"
            })),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["host"], "127.0.0.1");
    assert_eq!(json["canAdd"], true);
    assert_eq!(json["facts"]["os"], "Linux");
    assert_eq!(json["facts"]["ramMb"], 16384);
    assert_eq!(
        h.state.remote_ssh.pins.status(&fake_key_line("127.0.0.1")),
        PinStatus::Same
    );
}

#[tokio::test]
async fn route_verify_rejects_mismatched_fingerprint() {
    let h = TestHarness::new(true);
    let bad_fp = "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    let (status, json) = h
        .call(
            Method::POST,
            "/api/remote/verify",
            Some(json!({
                "host": "127.0.0.1",
                "user": "luca",
                "fingerprint": bad_fp,
                "password": "secret"
            })),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(json["error"]["code"], "remote_fingerprint_mismatch");
}

#[tokio::test]
async fn route_plan_returns_steps_and_notes() {
    let h = TestHarness::new(true);
    let (status, json) = h
        .call(
            Method::POST,
            "/api/remote/plan",
            Some(json!({
                "host": "127.0.0.1",
                "home": "/home/luca",
                "os": "Linux",
                "name": "worker-1",
                "install_key": true
            })),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["level"], "folder");
    assert!(!json["steps"].as_array().unwrap().is_empty());
    assert_eq!(json["notes"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn route_install_progress_returns_404_for_unknown_job() {
    let h = TestHarness::new(true);
    let (status, _) = h
        .call(Method::GET, "/api/remote/installs/ri-doesnotexist", None, true)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn route_list_machines_and_forget_only_remove() {
    let h = TestHarness::new(true);
    let record = RemoteMachine {
        machine: "box1".into(),
        host: "127.0.0.1".into(),
        ssh_port: 22,
        ssh_user: "luca".into(),
        fingerprint: fake_fingerprint("127.0.0.1"),
        level: "folder".into(),
        box_dir: "/home/luca/metaservice-box".into(),
        ssh_directory: "/home/luca/.ssh".into(),
        agent_port: 9101,
        engine: "incus".into(),
        key_name: Some("machine:box1".into()),
        key_file: None,
        key_marker: None,
        key_file_created: false,
        ssh_dir_created: false,
    };
    h.state
        .remote_machines
        .save(&record, h.state.now())
        .unwrap();
    h.state
        .remote_ssh
        .pins
        .pin(&fake_key_line("127.0.0.1"))
        .unwrap();

    let (status, json) = h.call(Method::GET, "/api/remote/machines", None, true).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["machines"].as_array().unwrap().len(), 1);
    assert_eq!(json["machines"][0]["machine"], "box1");
    assert_eq!(json["machines"][0]["hasKey"], true);

    let (rm_status, _) = h
        .call(
            Method::POST,
            "/api/remote/machines/box1/remove",
            Some(json!({ "forget_only": true })),
            true,
        )
        .await;
    assert_eq!(rm_status, StatusCode::NO_CONTENT);
    assert!(h.state.remote_machines.get("box1").unwrap().is_none());
    assert_eq!(
        h.state.remote_ssh.pins.status(&fake_key_line("127.0.0.1")),
        PinStatus::New
    );
}

#[tokio::test]
async fn route_remove_unknown_machine_returns_404() {
    let h = TestHarness::new(true);
    let (status, _) = h
        .call(
            Method::POST,
            "/api/remote/machines/unknown-box/remove",
            Some(json!({ "forget_only": true })),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn route_fix_returns_ok_when_part_already_installed() {
    let h = TestHarness::new(true);
    let fp = fake_fingerprint("127.0.0.1");
    let (status, json) = h
        .call(
            Method::POST,
            "/api/remote/fix",
            Some(json!({
                "host": "127.0.0.1",
                "user": "luca",
                "fingerprint": fp,
                "password": "secret",
                "fix": "python",
                "sudo_password": "sudo-secret"
            })),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["host"], "127.0.0.1");
}

#[tokio::test]
async fn route_probe_rate_limits_after_10_requests_per_minute() {
    let h = TestHarness::new(true);
    for _ in 0..10 {
        let (status, _) = h
            .call(
                Method::POST,
                "/api/remote/probe",
                Some(json!({ "host": "127.0.0.1" })),
                true,
            )
            .await;
        assert_eq!(status, StatusCode::OK);
    }
    let (status, _) = h
        .call(
            Method::POST,
            "/api/remote/probe",
            Some(json!({ "host": "127.0.0.1" })),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
}
