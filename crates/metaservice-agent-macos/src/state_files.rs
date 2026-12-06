//! State directory persistence for `metaservice-agent-macos`.

use std::fs;
use std::path::{Path, PathBuf};
use serde::{de::DeserializeOwned, Serialize};

pub const PID_FILE: &str = "agent.pid";
pub const AGENT_TOKEN_FILE: &str = "agent.token";
pub const COMMAND_TOKEN_FILE: &str = "command.token";
pub const AGENT_JSON_FILE: &str = "agent.json";
pub const WORKLOADS_JSON_FILE: &str = "workloads.json";
pub const COMMANDS_JSON_FILE: &str = "commands.json";
pub const STORAGE_JSON_FILE: &str = "storage.json";
pub const BUNDLE_JSON_FILE: &str = "bundle.json";
pub const BACKUPS_DIR: &str = "backups";

#[derive(Debug, Clone)]
pub struct StateFiles {
    root: PathBuf,
}

impl StateFiles {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn ensure_layout(&self) -> Result<(), String> {
        fs::create_dir_all(&self.root)
            .map_err(|e| format!("create state dir {}: {e}", self.root.display()))?;
        fs::create_dir_all(self.backups_dir())
            .map_err(|e| format!("create backups dir: {e}"))?;
        Ok(())
    }

    pub fn pid_path(&self) -> PathBuf {
        self.root.join(PID_FILE)
    }

    pub fn agent_token_path(&self) -> PathBuf {
        self.root.join(AGENT_TOKEN_FILE)
    }

    pub fn command_token_path(&self) -> PathBuf {
        self.root.join(COMMAND_TOKEN_FILE)
    }

    pub fn agent_json_path(&self) -> PathBuf {
        self.root.join(AGENT_JSON_FILE)
    }

    pub fn workloads_json_path(&self) -> PathBuf {
        self.root.join(WORKLOADS_JSON_FILE)
    }

    pub fn commands_json_path(&self) -> PathBuf {
        self.root.join(COMMANDS_JSON_FILE)
    }

    pub fn storage_json_path(&self) -> PathBuf {
        self.root.join(STORAGE_JSON_FILE)
    }

    pub fn bundle_json_path(&self) -> PathBuf {
        self.root.join(BUNDLE_JSON_FILE)
    }

    pub fn backups_dir(&self) -> PathBuf {
        self.root.join(BACKUPS_DIR)
    }

    pub fn write_pid(&self) -> Result<(), String> {
        let pid = std::process::id().to_string();
        atomic_write(&self.pid_path(), pid.as_bytes(), false)
    }

    pub fn read_or_create_token(&self, path: &Path) -> Result<String, String> {
        if path.exists() {
            let raw = fs::read_to_string(path)
                .map_err(|e| format!("read token {}: {e}", path.display()))?;
            let trimmed = raw.trim().to_string();
            if !trimmed.is_empty() {
                return Ok(trimmed);
            }
        }
        let token = generate_hex_token();
        atomic_write(path, token.as_bytes(), true)?;
        Ok(token)
    }

    pub fn read_json<T: DeserializeOwned>(&self, path: &Path) -> Option<T> {
        let raw = fs::read_to_string(path).ok()?;
        serde_json::from_str(&raw).ok()
    }

    pub fn write_json<T: Serialize>(&self, path: &Path, value: &T) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(value)
            .map_err(|e| format!("serialize {}: {e}", path.display()))?;
        atomic_write(path, &bytes, false)
    }
}

fn generate_hex_token() -> String {
    use rand::RngCore;
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

fn atomic_write(path: &Path, data: &[u8], secret_mode: bool) -> Result<(), String> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, data).map_err(|e| format!("write {}: {e}", tmp.display()))?;
    if secret_mode {
        set_mode_0600(&tmp)?;
    }
    fs::rename(&tmp, path).map_err(|e| format!("rename to {}: {e}", path.display()))?;
    Ok(())
}

#[cfg(unix)]
fn set_mode_0600(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let perms = fs::Permissions::from_mode(0o600);
    fs::set_permissions(path, perms)
        .map_err(|e| format!("chmod 0600 {}: {e}", path.display()))
}

#[cfg(not(unix))]
fn set_mode_0600(_path: &Path) -> Result<(), String> {
    Ok(())
}
