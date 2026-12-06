//! Config tests (`RootConfigTests`).

use super::*;
use std::os::unix::fs::PermissionsExt;

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

fn env_file(dir: &tempfile::TempDir, text: &str, mode: u32) -> String {
    let path = dir.path().join(".env");
    std::fs::write(&path, text).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
    path.to_string_lossy().into_owned()
}

fn load(list: &[&str]) -> Result<RootConfig, ConfigError> {
    ConfigLoader::load(&args(list))
}

#[test]
fn unknown_option_is_refused() {
    let error = load(&["--nope", "1"]).unwrap_err();
    assert_eq!(error.0, "unknown or incomplete option --nope");
}

#[test]
fn option_without_value_is_refused() {
    assert!(load(&["--port"]).unwrap_err().0.contains("unknown or incomplete option --port"));
}

#[test]
fn all_fifteen_flags_parse() {
    let dir = tempfile::tempdir().unwrap();
    let env = dir.path().join("none.env");
    let config = load(&[
        "--env-file", env.to_str().unwrap(), "--db", "d.sqlite3", "--port", "9200", "--bind", "127.0.0.1",
        "--agent-port", "9202", "--agent-bind", "10.0.0.5", "--agent-binary", "/bin/agent",
        "--public-url", "https://x.example", "--ui-dir", "/ui", "--bundle-dir", "/b",
        "--remote-allow-loopback", "YES", "--agent-builds-dir", "/builds", "--remote-engine", "simulated",
        "--remote-tries", "7", "--history-interval", "2",
    ])
    .unwrap();
    assert_eq!((config.port, config.agent_listen_port), (9200, 9202));
    assert_eq!(config.agent_listen_bind, "10.0.0.5");
    assert_eq!(config.database_path, "d.sqlite3");
    assert_eq!(config.public_base_url, "https://x.example");
    assert!(config.remote_allow_loopback);
    assert_eq!(config.remote_engine.as_deref(), Some("simulated"));
    assert_eq!((config.remote_tries_per_minute, config.history_interval_seconds), (7, 2));
    assert_eq!(config.bundle_directory.as_deref(), Some("/b"));
    assert_eq!(config.agent_builds_directory.as_deref(), Some("/builds"));
}

#[test]
fn defaults_match_swift() {
    let config = RootConfig::new("x");
    assert_eq!((config.port, config.agent_listen_port), (9100, 9102));
    assert_eq!(config.public_base_url, "http://localhost:9100");
    assert_eq!(config.session_cookie_name(), "ms_session");
}

#[test]
fn https_public_url_uses_host_cookie() {
    let mut config = RootConfig::new("x");
    config.public_base_url = "https://meta.example".into();
    assert!(config.cookies_are_secure());
    assert_eq!(config.session_cookie_name(), "__Host-ms_session");
}

#[test]
fn bad_ports_are_refused() {
    for bad in ["0", "65536", "abc", "-1"] {
        assert_eq!(load(&["--port", bad]).unwrap_err().0, "bad port", "{bad}");
        assert_eq!(load(&["--agent-port", bad]).unwrap_err().0, "bad agent port", "{bad}");
    }
}

#[test]
fn non_loopback_bind_is_refused() {
    let error = load(&["--bind", "0.0.0.0"]).unwrap_err();
    assert!(error.0.contains("operator listener"));
}

#[test]
fn remote_tries_and_interval_ranges() {
    assert!(load(&["--remote-tries", "0"]).is_err());
    assert!(load(&["--remote-tries", "61"]).is_err());
    assert!(load(&["--history-interval", "3601"]).is_err());
}

#[test]
fn env_file_with_loose_mode_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = env_file(&dir, "ROOT_PORT=9300\n", 0o644);
    let error = load(&["--env-file", &path]).unwrap_err();
    assert!(error.0.contains("mode 600"));
}

#[test]
fn env_file_values_apply_and_flags_win() {
    let dir = tempfile::tempdir().unwrap();
    let path = env_file(&dir, "ROOT_PORT=9300\nPUBLIC_BASE_URL=\"https://p.example\"\nROOT_AGENT_PORT=9301\n", 0o600);
    let config = load(&["--env-file", &path, "--port", "9400"]).unwrap();
    assert_eq!(config.port, 9400);
    assert_eq!(config.agent_listen_port, 9301);
    assert_eq!(config.public_base_url, "https://p.example");
}

#[test]
fn parse_env_rules() {
    let values = parse_env("# c\nA=1\n  B = 'two' \nC=\nD=\"\"\nnoequals\nE=a=b\n");
    assert_eq!(values.get("A").map(String::as_str), Some("1"));
    assert_eq!(values.get("B").map(String::as_str), Some("two"));
    assert!(!values.contains_key("C"));
    assert!(!values.contains_key("D"));
    assert_eq!(values.get("E").map(String::as_str), Some("a=b"));
    assert_eq!(values.len(), 3);
}

#[test]
fn short_setup_token_is_refused_naming_variable() {
    let env = parse_env("ROOT_SETUP_TOKEN=short\n");
    let error = apply_env(&env, &mut RootConfig::new("x")).unwrap_err();
    assert!(error.0.contains("ROOT_SETUP_TOKEN"));
    let ok = parse_env("ROOT_SETUP_TOKEN=0123456789abcdef\n");
    let mut config = RootConfig::new("x");
    apply_env(&ok, &mut config).unwrap();
    assert_eq!(config.setup_token.as_deref(), Some("0123456789abcdef"));
}

#[test]
fn join_share_url_without_key_file_is_refused() {
    let env = parse_env("JOIN_SHARE_ADMIN_URL=https://hub.example\n");
    let error = apply_env(&env, &mut RootConfig::new("x")).unwrap_err();
    assert!(error.0.contains("JOIN_SHARE_ADMIN_KEY_FILE"));
}

#[test]
fn join_share_key_file_without_url_is_refused() {
    let env = parse_env("JOIN_SHARE_ADMIN_KEY_FILE=/k\n");
    let error = apply_env(&env, &mut RootConfig::new("x")).unwrap_err();
    assert!(error.0.contains("JOIN_SHARE_ADMIN_URL"));
}

#[test]
fn join_share_pair_applies_and_trims_slash() {
    let env = parse_env("JOIN_SHARE_ADMIN_URL=https://hub.example/\nJOIN_SHARE_ADMIN_KEY_FILE=/k/key\n");
    let mut config = RootConfig::new("x");
    apply_env(&env, &mut config).unwrap();
    assert_eq!(config.join_share_admin_url.as_deref(), Some("https://hub.example"));
    assert_eq!(config.join_share_admin_key_file.as_deref(), Some("/k/key"));
}

#[test]
fn join_share_bad_url_is_refused() {
    let env = parse_env("JOIN_SHARE_ADMIN_URL=http://evil.example\nJOIN_SHARE_ADMIN_KEY_FILE=/k\n");
    assert!(apply_env(&env, &mut RootConfig::new("x")).unwrap_err().0.contains("JOIN_SHARE_ADMIN_URL"));
}

#[test]
fn sandbox_domain_validation() {
    let mut config = RootConfig::new("x");
    apply_env(&parse_env("SANDBOX_DOMAIN=sb.example.com\n"), &mut config).unwrap();
    assert_eq!(config.sandbox_domain, "sb.example.com");
    for bad in ["Upper.com", "nodot", ".x.com", "x.com."] {
        let env = parse_env(&format!("SANDBOX_DOMAIN={bad}\n"));
        assert!(apply_env(&env, &mut RootConfig::new("x")).is_err(), "{bad}");
    }
}

#[test]
fn absolute_path_folds_dots() {
    assert_eq!(absolute_path("/a/b/../c/./d"), "/a/c/d");
}

#[test]
fn bad_env_port_names_variable() {
    let env = parse_env("ROOT_PORT=0\n");
    assert_eq!(apply_env(&env, &mut RootConfig::new("x")).unwrap_err().0, "bad ROOT_PORT");
}
