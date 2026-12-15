//! Parent settings: command line plus a protected `.env` file (`Config/RootConfig.swift`).

mod loader;

#[cfg(test)]
mod tests;

pub use loader::{absolute_path, apply_env, apply_options, parse_env, parse_options, ConfigLoader};

use std::fmt;

pub const DEFAULT_OPERATOR_PORT: u16 = 9100;
pub const DEFAULT_AGENT_PORT: u16 = 9102;
pub const DEFAULT_ENV_FILE: &str = ".env";
pub const DEFAULT_DATABASE: &str = "state/root.sqlite3";
pub const DEFAULT_SANDBOX_DOMAIN: &str = "ruvio.site";
pub const DEFAULT_PUBLIC_URL: &str = "http://localhost:9100";
pub const HISTORY_INTERVAL_DEFAULT: i64 = 10;
pub const SECURITY_POLL_DEFAULT: i64 = 60;
pub const AUDIT_INTERVAL_DEFAULT: i64 = 4;
pub const SESSION_COOKIE_PLAIN: &str = "ms_session";
pub const SESSION_COOKIE_SECURE: &str = "__Host-ms_session";

/// A refusal to start, with the plain text printed to the operator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError(pub String);

impl ConfigError {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ConfigError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootConfig {
    pub port: u16,
    pub bind: String,
    pub agent_listen_port: u16,
    pub agent_listen_bind: String,
    pub public_base_url: String,
    pub database_path: String,
    pub ui_directory: String,
    pub bundle_directory: Option<String>,
    pub setup_token: Option<String>,
    pub agent_binary: String,
    pub remote_allow_loopback: bool,
    pub agent_builds_directory: Option<String>,
    pub remote_engine: Option<String>,
    pub remote_tries_per_minute: i64,
    pub history_interval_seconds: i64,
    pub security_poll_seconds: i64,
    /// Hours between full security audits of every machine.
    pub audit_interval_hours: i64,
    pub env_file: String,
    pub sandbox_domain: String,
    pub join_share_admin_url: Option<String>,
    pub join_share_admin_key_file: Option<String>,
}

impl RootConfig {
    pub fn new(database_path: impl Into<String>) -> Self {
        Self {
            port: DEFAULT_OPERATOR_PORT,
            bind: "127.0.0.1".into(),
            agent_listen_port: DEFAULT_AGENT_PORT,
            agent_listen_bind: "127.0.0.1".into(),
            public_base_url: DEFAULT_PUBLIC_URL.into(),
            database_path: database_path.into(),
            ui_directory: "../../frontend/dist".into(),
            bundle_directory: None,
            setup_token: None,
            agent_binary: "../../agent/macos/.build/debug/metaservice-agent".into(),
            remote_allow_loopback: false,
            agent_builds_directory: Some("state/agent-builds".into()),
            remote_engine: None,
            remote_tries_per_minute: 4,
            history_interval_seconds: HISTORY_INTERVAL_DEFAULT,
            security_poll_seconds: SECURITY_POLL_DEFAULT,
            audit_interval_hours: AUDIT_INTERVAL_DEFAULT,
            env_file: DEFAULT_ENV_FILE.into(),
            sandbox_domain: DEFAULT_SANDBOX_DOMAIN.into(),
            join_share_admin_url: None,
            join_share_admin_key_file: None,
        }
    }

    pub fn cookies_are_secure(&self) -> bool {
        self.public_base_url.starts_with("https://")
    }

    pub fn session_cookie_name(&self) -> &'static str {
        if self.cookies_are_secure() {
            SESSION_COOKIE_SECURE
        } else {
            SESSION_COOKIE_PLAIN
        }
    }
}
