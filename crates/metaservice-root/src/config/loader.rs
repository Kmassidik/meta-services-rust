//! Command-line and `.env` parsing (`ConfigLoader` in `RootConfig.swift`).

use super::{ConfigError, RootConfig, DEFAULT_DATABASE, DEFAULT_ENV_FILE};
use crate::setup_gate::SetupGate;
use root_core::{JoinShareRules, OperatorGate};
use std::collections::HashMap;
use std::ops::RangeInclusive;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

pub const OPTION_NAMES: [&str; 15] = [
    "--env-file",
    "--db",
    "--port",
    "--bind",
    "--agent-port",
    "--agent-bind",
    "--agent-binary",
    "--public-url",
    "--ui-dir",
    "--bundle-dir",
    "--remote-allow-loopback",
    "--agent-builds-dir",
    "--remote-engine",
    "--remote-tries",
    "--history-interval",
];
const TRUTHY: [&str; 3] = ["yes", "true", "1"];
const OWNER_ONLY_MASK: u32 = 0o077;
const REMOTE_TRIES_RANGE: RangeInclusive<i64> = 1..=60;
const INTERVAL_RANGE: RangeInclusive<i64> = 1..=3600;
const AUDIT_HOURS_RANGE: RangeInclusive<i64> = 1..=24;
const MAX_HOST_NAME: usize = 253;
const LOOPBACK_ONLY: &str = "the operator listener has no sign-in, so it must bind to this machine (127.0.0.1); put a proxy with its own access control in front for remote use";

pub struct ConfigLoader;

impl ConfigLoader {
    pub fn load(arguments: &[String]) -> Result<RootConfig, ConfigError> {
        let options = parse_options(arguments)?;
        let database = options.get("--db").map_or(DEFAULT_DATABASE, String::as_str);
        let mut config = RootConfig::new(database);
        let env_path = options.get("--env-file").map_or(DEFAULT_ENV_FILE, String::as_str);
        config.env_file = env_path.to_string();
        if Path::new(env_path).exists() {
            require_protected(env_path)?;
            let text = std::fs::read_to_string(env_path)
                .map_err(|error| ConfigError::new(format!("cannot read {env_path}: {error}")))?;
            apply_env(&parse_env(&text), &mut config)?;
        }
        apply_options(&options, &mut config)?;
        config.agent_binary = absolute_path(&config.agent_binary);
        config.agent_builds_directory = config.agent_builds_directory.as_deref().map(absolute_path);
        Ok(config)
    }
}

/// A path written out in full and with `.`/`..` folded, without touching the disk.
pub fn absolute_path(path: &str) -> String {
    let base = std::env::current_dir().unwrap_or_default();
    let mut result = PathBuf::new();
    for part in base.join(path).components() {
        match part {
            Component::ParentDir => {
                result.pop();
            }
            Component::CurDir => {}
            other => result.push(other),
        }
    }
    result.to_string_lossy().into_owned()
}

pub fn parse_options(arguments: &[String]) -> Result<HashMap<String, String>, ConfigError> {
    let mut result = HashMap::new();
    let mut index = 0;
    while index < arguments.len() {
        let name = &arguments[index];
        let known = OPTION_NAMES.contains(&name.as_str());
        let Some(value) = arguments.get(index + 1).filter(|_| known) else {
            return Err(ConfigError::new(format!("unknown or incomplete option {name}")));
        };
        result.insert(name.clone(), value.clone());
        index += 2;
    }
    Ok(result)
}

fn port_from(text: &str, label: &str) -> Result<u16, ConfigError> {
    match text.parse::<u32>() {
        Ok(port) if (1..=65535).contains(&port) => Ok(port as u16),
        _ => Err(ConfigError::new(format!("bad {label}"))),
    }
}

fn truthy(text: &str) -> bool {
    TRUTHY.contains(&text.to_lowercase().as_str())
}

fn number(
    text: Option<&String>,
    name: &str,
    range: RangeInclusive<i64>,
    fallback: i64,
) -> Result<i64, ConfigError> {
    let Some(text) = text else { return Ok(fallback) };
    match text.parse::<i64>() {
        Ok(value) if range.contains(&value) => Ok(value),
        _ => Err(ConfigError::new(format!(
            "{name} must be a whole number from {} to {}",
            range.start(),
            range.end()
        ))),
    }
}

pub fn apply_options(
    options: &HashMap<String, String>,
    config: &mut RootConfig,
) -> Result<(), ConfigError> {
    if let Some(text) = options.get("--port") {
        config.port = port_from(text, "port")?;
    }
    if let Some(text) = options.get("--agent-port") {
        config.agent_listen_port = port_from(text, "agent port")?;
    }
    let text_or = |name: &str, current: &String| options.get(name).unwrap_or(current).clone();
    config.agent_binary = text_or("--agent-binary", &config.agent_binary);
    config.bind = text_or("--bind", &config.bind);
    config.agent_listen_bind = text_or("--agent-bind", &config.agent_listen_bind);
    if !OperatorGate::is_loopback(&config.bind) {
        return Err(ConfigError::new(LOOPBACK_ONLY));
    }
    config.public_base_url = text_or("--public-url", &config.public_base_url);
    config.ui_directory = text_or("--ui-dir", &config.ui_directory);
    config.bundle_directory = options.get("--bundle-dir").cloned().or(config.bundle_directory.take());
    if let Some(text) = options.get("--remote-allow-loopback") {
        config.remote_allow_loopback = truthy(text);
    }
    config.agent_builds_directory = options
        .get("--agent-builds-dir")
        .cloned()
        .or(config.agent_builds_directory.take());
    config.remote_engine = options.get("--remote-engine").cloned().or(config.remote_engine.take());
    config.remote_tries_per_minute = number(
        options.get("--remote-tries"),
        "--remote-tries",
        REMOTE_TRIES_RANGE,
        config.remote_tries_per_minute,
    )?;
    config.history_interval_seconds = number(
        options.get("--history-interval"),
        "--history-interval",
        INTERVAL_RANGE,
        config.history_interval_seconds,
    )?;
    Ok(())
}

/// A file holding secrets must not be readable by anyone but its owner.
pub fn require_protected(path: &str) -> Result<(), ConfigError> {
    let metadata = std::fs::metadata(path)
        .map_err(|error| ConfigError::new(format!("cannot read {path}: {error}")))?;
    if metadata.permissions().mode() & OWNER_ONLY_MASK != 0 {
        return Err(ConfigError::new(format!("{path} must be mode 600 (owner only)")));
    }
    Ok(())
}

/// `KEY=value` lines; `#` comments; quotes trimmed; a blank value means "not set".
pub fn parse_env(text: &str) -> HashMap<String, String> {
    let mut values = HashMap::new();
    for line in text.split('\n') {
        let trimmed = line.trim();
        if trimmed.starts_with('#') {
            continue;
        }
        let Some((key, value)) = trimmed.split_once('=') else { continue };
        let unquoted = value.trim().trim_matches(|c| c == '"' || c == '\'');
        if unquoted.is_empty() {
            continue;
        }
        values.insert(key.trim().to_string(), unquoted.to_string());
    }
    values
}

pub fn apply_env(env: &HashMap<String, String>, config: &mut RootConfig) -> Result<(), ConfigError> {
    let text_or = |name: &str, current: &String| env.get(name).unwrap_or(current).clone();
    config.public_base_url = text_or("PUBLIC_BASE_URL", &config.public_base_url);
    config.bind = text_or("ROOT_BIND", &config.bind);
    config.agent_listen_bind = text_or("ROOT_AGENT_BIND", &config.agent_listen_bind);
    config.agent_binary = text_or("AGENT_BINARY", &config.agent_binary);
    config.agent_builds_directory = env
        .get("AGENT_BUILDS_DIR")
        .cloned()
        .or(config.agent_builds_directory.take());
    if let Some(text) = env.get("ROOT_REMOTE_ALLOW_LOOPBACK") {
        config.remote_allow_loopback = truthy(text);
    }
    if let Some(text) = env.get("ROOT_AGENT_PORT") {
        config.agent_listen_port = port_from(text, "ROOT_AGENT_PORT")?;
    }
    if let Some(text) = env.get("ROOT_PORT") {
        config.port = port_from(text, "ROOT_PORT")?;
    }
    config.history_interval_seconds = number(
        env.get("HISTORY_INTERVAL_SECONDS"),
        "HISTORY_INTERVAL_SECONDS",
        INTERVAL_RANGE,
        config.history_interval_seconds,
    )?;
    config.security_poll_seconds = number(
        env.get("SECURITY_POLL_SECONDS"),
        "SECURITY_POLL_SECONDS",
        INTERVAL_RANGE,
        config.security_poll_seconds,
    )?;
    config.audit_interval_hours = number(
        env.get("MS_AUDIT_INTERVAL_HOURS"),
        "MS_AUDIT_INTERVAL_HOURS",
        AUDIT_HOURS_RANGE,
        config.audit_interval_hours,
    )?;
    apply_sandboxes(env, config)?;
    apply_join_share(env, config)?;
    apply_setup_token(env, config)
}

fn apply_setup_token(env: &HashMap<String, String>, config: &mut RootConfig) -> Result<(), ConfigError> {
    let Some(token) = env.get(SetupGate::VARIABLE) else { return Ok(()) };
    if token.chars().count() < SetupGate::MIN_LENGTH {
        return Err(ConfigError::new(format!(
            "{} must be at least {} characters",
            SetupGate::VARIABLE,
            SetupGate::MIN_LENGTH
        )));
    }
    config.setup_token = Some(token.clone());
    Ok(())
}

fn apply_sandboxes(env: &HashMap<String, String>, config: &mut RootConfig) -> Result<(), ConfigError> {
    let Some(text) = env.get("SANDBOX_DOMAIN") else { return Ok(()) };
    config.sandbox_domain = host_name(text, "SANDBOX_DOMAIN")?;
    Ok(())
}

fn host_name(text: &str, name: &str) -> Result<String, ConfigError> {
    let allowed = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '-';
    let fine = !text.is_empty()
        && text.chars().count() <= MAX_HOST_NAME
        && text.chars().all(allowed)
        && !text.starts_with('.')
        && !text.ends_with('.')
        && text.contains('.');
    if !fine {
        return Err(ConfigError::new(format!(
            "{name} must be a lowercase host name such as sandbox.example.com"
        )));
    }
    Ok(text.to_string())
}

fn apply_join_share(env: &HashMap<String, String>, config: &mut RootConfig) -> Result<(), ConfigError> {
    let url = env.get("JOIN_SHARE_ADMIN_URL");
    let key_file = env.get("JOIN_SHARE_ADMIN_KEY_FILE");
    let (Some(url), Some(key_file)) = (url, key_file) else {
        return join_share_half_set(url.is_some(), key_file.is_some());
    };
    if !JoinShareRules::is_acceptable_admin_url(url) {
        return Err(ConfigError::new("JOIN_SHARE_ADMIN_URL must be an https address (http only for 127.0.0.1 or localhost) with no login, path or query in it"));
    }
    config.join_share_admin_url = Some(url.strip_suffix('/').unwrap_or(url).to_string());
    config.join_share_admin_key_file = Some(absolute_path(&expand_tilde(key_file)));
    Ok(())
}

fn join_share_half_set(has_url: bool, has_key: bool) -> Result<(), ConfigError> {
    if has_url {
        return Err(ConfigError::new("JOIN_SHARE_ADMIN_URL needs JOIN_SHARE_ADMIN_KEY_FILE as well"));
    }
    if has_key {
        return Err(ConfigError::new("JOIN_SHARE_ADMIN_KEY_FILE needs JOIN_SHARE_ADMIN_URL as well"));
    }
    Ok(())
}

fn expand_tilde(path: &str) -> String {
    let Some(rest) = path.strip_prefix("~/") else { return path.to_string() };
    let home = std::env::var("HOME").unwrap_or_default();
    format!("{home}/{rest}")
}
