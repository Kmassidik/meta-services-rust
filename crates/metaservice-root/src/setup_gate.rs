//! First-run lock: until the admin exists, creating it needs `ROOT_SETUP_TOKEN` (`Config/SetupGate.swift`).

use crate::config::ConfigError;
use ms_core::Tokens;
use parking_lot::Mutex;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;

const FILE_MODE: u32 = 0o600;
const COMMENT: &str = "# first-run setup token, made by the Root; creating the admin login needs it\n";

pub struct SetupGate {
    token: Mutex<Option<String>>,
    pub env_file: String,
}

impl SetupGate {
    pub const VARIABLE: &'static str = "ROOT_SETUP_TOKEN";
    pub const MIN_LENGTH: usize = 16;

    pub fn new(token: Option<String>, env_file: impl Into<String>) -> Self {
        Self { token: Mutex::new(token), env_file: env_file.into() }
    }

    /// Closed when the admin exists; open with the configured token; else open with a new token written to the env file.
    pub fn prepare(
        configured: Option<String>,
        admin_exists: bool,
        env_file: &str,
    ) -> Result<Self, ConfigError> {
        if admin_exists {
            return Ok(Self::new(None, env_file));
        }
        if let Some(token) = configured {
            return Ok(Self::new(Some(token), env_file));
        }
        let made = Tokens::random();
        write_token(env_file, &made)?;
        Ok(Self::new(Some(made), env_file))
    }

    pub fn is_open(&self) -> bool {
        self.token.lock().is_some()
    }

    pub fn accepts(&self, given: &str) -> bool {
        let guard = self.token.lock();
        guard.as_deref().is_some_and(|token| Tokens::constant_time_eq(token, given))
    }

    pub fn close(&self) {
        *self.token.lock() = None;
    }
}

fn write_token(env_file: &str, token: &str) -> Result<(), ConfigError> {
    let existing = std::fs::read_to_string(env_file).unwrap_or_default();
    let separator = if existing.is_empty() || existing.ends_with('\n') { "" } else { "\n" };
    let text = format!("{existing}{separator}{COMMENT}{}={token}\n", SetupGate::VARIABLE);
    let temporary = format!("{env_file}.new");
    let failure = || ConfigError::new(format!("cannot write {} into {env_file}", SetupGate::VARIABLE));
    let written = write_private(&temporary, &text).is_ok();
    if written && std::fs::rename(&temporary, env_file).is_ok() {
        return Ok(());
    }
    let _ = std::fs::remove_file(&temporary);
    Err(failure())
}

fn write_private(path: &str, text: &str) -> std::io::Result<()> {
    let _ = std::fs::remove_file(path);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(FILE_MODE)
        .open(path)?;
    file.write_all(text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn closed_when_admin_exists() {
        let gate = SetupGate::prepare(None, true, "/nonexistent/x").unwrap();
        assert!(!gate.is_open());
        assert!(!gate.accepts("anything"));
    }

    #[test]
    fn configured_token_is_used() {
        let gate = SetupGate::prepare(Some("a".repeat(20)), false, "/nonexistent/x").unwrap();
        assert!(gate.is_open());
        assert!(gate.accepts(&"a".repeat(20)));
        assert!(!gate.accepts("nope"));
        gate.close();
        assert!(!gate.accepts(&"a".repeat(20)));
    }

    #[test]
    fn first_run_writes_token_mode_600_and_keeps_existing_text() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".env");
        std::fs::write(&path, "KEEP=1").unwrap();
        let gate = SetupGate::prepare(None, false, path.to_str().unwrap()).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("KEEP=1\n"));
        let line = text.lines().find(|l| l.starts_with("ROOT_SETUP_TOKEN=")).unwrap();
        assert!(gate.accepts(line.trim_start_matches("ROOT_SETUP_TOKEN=")));
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert!(!dir.path().join(".env.new").exists());
    }

    #[test]
    fn unwritable_env_file_is_an_error() {
        let result = SetupGate::prepare(None, false, "/nonexistent-dir/.env");
        assert!(result.is_err());
    }
}
