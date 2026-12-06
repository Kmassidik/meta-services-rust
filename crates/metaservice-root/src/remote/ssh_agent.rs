//! Private `ssh-agent` owned by the Parent (`Root/Remote/SshAgentHost.swift`).
//! Keys are loaded via `ssh-add -` on stdin (never written unencrypted to disk)
//! and unloaded via `ssh-add -d -` before DB removal.

use crate::remote::ssh_process::{SshProcess, SshProcessFailure};
use parking_lot::Mutex;
use rand::RngCore;
use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

pub const DEFAULT_SSH_AGENT_BIN: &str = "/usr/bin/ssh-agent";
pub const DEFAULT_SSH_ADD_BIN: &str = "/usr/bin/ssh-add";

const SOCKET_DIR_MODE: u32 = 0o700;
const SOCKET_WAIT_ATTEMPTS: usize = 50;
const SOCKET_WAIT_STEP: Duration = Duration::from_millis(100);
const SSH_ADD_TIMEOUT: Duration = Duration::from_secs(10);

struct AgentInner {
    child: Option<Child>,
    directory: Option<PathBuf>,
    loaded: HashSet<String>,
}

pub struct SshAgentHost {
    agent_bin: String,
    add_bin: String,
    inner: Mutex<AgentInner>,
}

impl Default for SshAgentHost {
    fn default() -> Self {
        Self::new(DEFAULT_SSH_AGENT_BIN, DEFAULT_SSH_ADD_BIN)
    }
}

impl SshAgentHost {
    pub fn new(agent_bin: impl Into<String>, add_bin: impl Into<String>) -> Self {
        Self {
            agent_bin: agent_bin.into(),
            add_bin: add_bin.into(),
            inner: Mutex::new(AgentInner {
                child: None,
                directory: None,
                loaded: HashSet::new(),
            }),
        }
    }

    pub fn socket(&self) -> Option<String> {
        let guard = self.inner.lock();
        guard
            .directory
            .as_ref()
            .map(|dir| dir.join("agent.sock").to_string_lossy().into_owned())
    }

    /// Starts the private agent if not already running; returns the socket path.
    pub fn ensure_running(&self) -> Result<String, SshProcessFailure> {
        let mut guard = self.inner.lock();
        if is_child_running(&mut guard.child) {
            if let Some(dir) = &guard.directory {
                return Ok(dir.join("agent.sock").to_string_lossy().into_owned());
            }
        }
        cleanup_inner(&mut guard);

        let folder = make_socket_dir().map_err(|_| SshProcessFailure::Missing)?;
        let sock_path = folder.join("agent.sock");
        let sock_str = sock_path.to_string_lossy().into_owned();

        let mut cmd = Command::new(&self.agent_bin);
        cmd.args(["-D", "-a", &sock_str])
            .env_clear()
            .envs(SshProcess::base_environment())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        let mut child = cmd.spawn().map_err(|_| {
            let _ = fs::remove_dir_all(&folder);
            SshProcessFailure::Missing
        })?;

        if !wait_for_socket(&sock_path) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = fs::remove_dir_all(&folder);
            return Err(SshProcessFailure::Missing);
        }

        guard.child = Some(child);
        guard.directory = Some(folder);
        guard.loaded.clear();
        Ok(sock_str)
    }

    /// Loads a private key into the agent once via stdin (`ssh-add -`).
    pub async fn add(&self, private_key: &str, name: &str) -> Result<(), SshProcessFailure> {
        let socket = self.ensure_running()?;
        if self.inner.lock().loaded.contains(name) {
            return Ok(());
        }
        let env = vec![("SSH_AUTH_SOCK".to_owned(), socket)];
        let result = SshProcess::run(
            &self.add_bin,
            &["-".to_owned()],
            Some(private_key.as_bytes()),
            &env,
            SSH_ADD_TIMEOUT,
            None,
        )
        .await?;
        if result.status != 0 {
            return Err(SshProcessFailure::Missing);
        }
        self.inner.lock().loaded.insert(name.to_owned());
        Ok(())
    }

    /// Unloads a key from the agent (`ssh-add -d -`) and evicts it from the cache.
    pub async fn remove(&self, public_key: &str, name: &str) -> Result<(), SshProcessFailure> {
        let socket = self.ensure_running()?;
        if !self.inner.lock().loaded.contains(name) {
            return Ok(());
        }
        let env = vec![("SSH_AUTH_SOCK".to_owned(), socket)];
        let result = SshProcess::run(
            &self.add_bin,
            &["-d".to_owned(), "-".to_owned()],
            Some(public_key.as_bytes()),
            &env,
            SSH_ADD_TIMEOUT,
            None,
        )
        .await?;
        if result.status != 0 {
            return Err(SshProcessFailure::Missing);
        }
        self.inner.lock().loaded.remove(name);
        Ok(())
    }

    pub fn stop(&self) {
        let mut guard = self.inner.lock();
        cleanup_inner(&mut guard);
    }
}

impl Drop for SshAgentHost {
    fn drop(&mut self) {
        self.stop();
    }
}

fn is_child_running(slot: &mut Option<Child>) -> bool {
    let Some(child) = slot.as_mut() else {
        return false;
    };
    matches!(child.try_wait(), Ok(None))
}

fn cleanup_inner(inner: &mut AgentInner) {
    if let Some(mut child) = inner.child.take() {
        let _ = child.kill();
        let _ = child.wait();
    }
    if let Some(dir) = inner.directory.take() {
        let _ = fs::remove_dir_all(dir);
    }
    inner.loaded.clear();
}

fn make_socket_dir() -> std::io::Result<PathBuf> {
    let uid = unsafe { libc::getuid() };
    let mut bytes = [0u8; 4];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    let suffix = hex::encode(bytes);
    let folder = PathBuf::from(format!("/tmp/ms-ssh-{uid}-{suffix}"));
    let mut builder = fs::DirBuilder::new();
    builder.mode(SOCKET_DIR_MODE);
    builder.create(&folder)?;
    Ok(folder)
}

fn wait_for_socket(path: &Path) -> bool {
    for _ in 0..SOCKET_WAIT_ATTEMPTS {
        if path.exists() {
            return true;
        }
        std::thread::sleep(SOCKET_WAIT_STEP);
    }
    false
}
