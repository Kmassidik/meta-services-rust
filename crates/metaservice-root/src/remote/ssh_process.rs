//! Subprocess runner for `ssh` / `ssh-keyscan` / `ssh-add` (`Root/Remote/SshProcess.swift`
//! + `Root/Remote/RemoteSsh.swift`). Fixed environment, askpass `0700` script, `<name>.pub`
//! selector files, host key scanning, key management, and one-shot script/file/command execution.

use crate::config::RootConfig;
use crate::remote::host_key_pins::{resolve_ipv4, HostKeyPins, PinStatus};
use crate::remote::ssh_agent::{SshAgentHost, DEFAULT_SSH_ADD_BIN, DEFAULT_SSH_AGENT_BIN};
use crate::remote::RemoteFailure;
use ms_core::{Clock, SecretBox, Throttle};
use root_core::remote::host_keys::HostKeys;
use root_core::remote::open_ssh_key::OpenSshKey;
use root_core::remote::parent_url::ParentUrl;
use root_core::remote::plan_scripts::PlanScripts;
use root_core::remote::remote_requests::Login;
use root_core::remote::remote_target::RemoteTarget;
use root_core::remote::ssh_arguments::{SshArguments, SshAuth};
use root_core::remote::ssh_errors::SshErrors;
use root_core::{LocalAddresses, Shell};
use root_store::{RemoteKey, RemoteKeyStore};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

pub const DEFAULT_SSH_BIN: &str = "/usr/bin/ssh";
pub const DEFAULT_SSH_KEYSCAN_BIN: &str = "/usr/bin/ssh-keyscan";
pub const DEFAULT_OUTPUT_LIMIT: usize = 1_048_576;
pub const SSH_OUTPUT_LIMIT: usize = 4 * 1_048_576;
pub const STDERR_TAIL_LIMIT: usize = 8_192;
pub const TRY_WINDOW_SECS: f64 = 60.0;
pub const SCAN_TIMEOUT: Duration = Duration::from_secs(15);
pub const PARENT_KEY_NAME: &str = "parent";

const SSH_DIR_MODE: u32 = 0o700;
const ASKPASS_MODE: u32 = 0o700;
const ASKPASS_SCRIPT: &str = "#!/bin/sh\nprintf '%s\\n' \"$METASERVICE_SSH_PASSWORD\"\n";

#[derive(Debug, Clone)]
pub struct SshResult {
    pub status: i32,
    pub output: String,
    pub errors: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SshProcessFailure {
    Missing,
    TimedOut,
    TooMuchOutput,
}

#[derive(Debug, Clone)]
pub struct SshBins {
    pub ssh: String,
    pub keyscan: String,
    pub agent: String,
    pub add: String,
}

impl Default for SshBins {
    fn default() -> Self {
        Self {
            ssh: DEFAULT_SSH_BIN.to_owned(),
            keyscan: DEFAULT_SSH_KEYSCAN_BIN.to_owned(),
            agent: DEFAULT_SSH_AGENT_BIN.to_owned(),
            add: DEFAULT_SSH_ADD_BIN.to_owned(),
        }
    }
}

pub struct SshProcess;

impl SshProcess {
    pub fn base_environment() -> Vec<(String, String)> {
        vec![
            ("PATH".to_owned(), "/usr/bin:/bin:/usr/sbin:/sbin".to_owned()),
            ("LANG".to_owned(), "C".to_owned()),
            ("LC_ALL".to_owned(), "C".to_owned()),
        ]
    }

    pub async fn run(
        executable: &str,
        arguments: &[String],
        input: Option<&[u8]>,
        extra_env: &[(String, String)],
        timeout: Duration,
        max_output: Option<usize>,
    ) -> Result<SshResult, SshProcessFailure> {
        if !is_executable(Path::new(executable)) {
            return Err(SshProcessFailure::Missing);
        }
        let limit = max_output.unwrap_or(DEFAULT_OUTPUT_LIMIT);
        let mut cmd = Command::new(executable);
        cmd.args(arguments)
            .env_clear()
            .envs(Self::base_environment())
            .envs(extra_env.iter().cloned())
            .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut child = cmd.spawn().map_err(|_| SshProcessFailure::Missing)?;
        if let (Some(bytes), Some(mut stdin)) = (input, child.stdin.take()) {
            let owned = bytes.to_vec();
            tokio::spawn(async move {
                let _ = stdin.write_all(&owned).await;
                let _ = stdin.shutdown().await;
            });
        }

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let err_task = tokio::spawn(async move { read_tail(stderr, STDERR_TAIL_LIMIT).await });

        let outcome = tokio::time::timeout(timeout, async {
            let out = read_capped(stdout, limit).await?;
            let status = child.wait().await.map_err(|_| SshProcessFailure::Missing)?;
            let err = err_task.await.unwrap_or_default();
            Ok::<SshResult, SshProcessFailure>(SshResult {
                status: status.code().unwrap_or(255),
                output: String::from_utf8_lossy(&out).into_owned(),
                errors: String::from_utf8_lossy(&err).into_owned(),
            })
        })
        .await;

        match outcome {
            Ok(res) => res,
            Err(_) => {
                let _ = child.kill().await;
                Err(SshProcessFailure::TimedOut)
            }
        }
    }
}

async fn read_capped(
    stream: Option<tokio::process::ChildStdout>,
    limit: usize,
) -> Result<Vec<u8>, SshProcessFailure> {
    let Some(mut reader) = stream else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = reader.read(&mut buf).await.unwrap_or(0);
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
        if out.len() > limit {
            return Err(SshProcessFailure::TooMuchOutput);
        }
    }
    Ok(out)
}

async fn read_tail(stream: Option<tokio::process::ChildStderr>, cap: usize) -> Vec<u8> {
    let Some(mut reader) = stream else {
        return Vec::new();
    };
    let mut err = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = reader.read(&mut buf).await.unwrap_or(0);
        if n == 0 {
            break;
        }
        err.extend_from_slice(&buf[..n]);
        if err.len() > cap {
            let drop_n = err.len() - cap;
            err.drain(..drop_n);
        }
    }
    err
}

pub fn is_executable(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    meta.is_file() && (meta.permissions().mode() & 0o111 != 0)
}

#[derive(Debug, Clone)]
pub struct SshCredentials {
    pub auth: SshAuth,
    pub environment: Vec<(String, String)>,
}

pub struct RemoteSsh {
    pub config: RootConfig,
    pub clock: Arc<dyn Clock>,
    pub keys: RemoteKeyStore,
    pub secrets: Arc<SecretBox>,
    pub throttle: Throttle,
    pub pins: HostKeyPins,
    pub bins: SshBins,
    pub agent: SshAgentHost,
    directory: PathBuf,
}

impl RemoteSsh {
    pub fn new(
        config: RootConfig,
        clock: Arc<dyn Clock>,
        keys: RemoteKeyStore,
        secrets: Arc<SecretBox>,
        throttle: Throttle,
    ) -> Self {
        Self::with_bins(config, clock, keys, secrets, throttle, SshBins::default())
    }

    pub fn with_bins(
        config: RootConfig,
        clock: Arc<dyn Clock>,
        keys: RemoteKeyStore,
        secrets: Arc<SecretBox>,
        throttle: Throttle,
        bins: SshBins,
    ) -> Self {
        let base = Path::new(&config.database_path)
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let directory = base.join("ssh");
        let pins = HostKeyPins::new(directory.join("known_hosts"));
        let agent = SshAgentHost::new(bins.agent.clone(), bins.add.clone());
        Self {
            config,
            clock,
            keys,
            secrets,
            throttle,
            pins,
            bins,
            agent,
            directory,
        }
    }

    pub fn stop(&self) {
        self.agent.stop();
    }

    pub fn allowed_address(&self, target: &RemoteTarget) -> Result<String, RemoteFailure> {
        let address = resolve_ipv4(&target.host).ok_or(RemoteFailure::Unreachable)?;
        let extra = std::collections::HashSet::new();
        if !RemoteTarget::allowed(&address, self.config.remote_allow_loopback, &extra) {
            return Err(RemoteFailure::NotAllowed);
        }
        Ok(address)
    }

    pub fn parent_url(&self) -> String {
        ParentUrl::make(i64::from(self.config.agent_listen_port))
    }

    pub fn reverse_port(&self, address: &str) -> Option<i64> {
        ParentUrl::reverse_port(
            i64::from(self.config.agent_listen_port),
            address,
            &LocalAddresses::all(),
        )
    }

    pub fn arrival_address(&self, address: &str) -> Option<String> {
        ParentUrl::arrival_address(address, &LocalAddresses::all())
    }

    pub fn allow_try(&self, target: &RemoteTarget) -> Result<(), RemoteFailure> {
        let key = format!("remote:{}:{}", target.host, target.port);
        let limit = usize::try_from(self.config.remote_tries_per_minute).unwrap_or(4);
        if !self.throttle.allow(&key, limit, TRY_WINDOW_SECS) {
            return Err(RemoteFailure::TooManyTries);
        }
        Ok(())
    }

    pub async fn scan_key(&self, target: &RemoteTarget) -> Result<(String, String), RemoteFailure> {
        let args = vec![
            "-T".to_owned(),
            "5".to_owned(),
            "-p".to_owned(),
            target.port.to_string(),
            "-t".to_owned(),
            "ed25519,ecdsa,rsa".to_owned(),
            target.host.clone(),
        ];
        let result = SshProcess::run(&self.bins.keyscan, &args, None, &[], SCAN_TIMEOUT, None)
            .await
            .map_err(|e| match e {
                SshProcessFailure::Missing => RemoteFailure::NoSsh,
                _ => RemoteFailure::Unreachable,
            })?;
        let line = HostKeys::choose_key(&result.output).ok_or(RemoteFailure::NoHostKey)?;
        let fingerprint =
            HostKeys::fingerprint_of_key_line(&line).ok_or(RemoteFailure::NoHostKey)?;
        Ok((line, fingerprint))
    }

    pub async fn login_methods(&self, target: &RemoteTarget) -> Option<Vec<String>> {
        let args = SshArguments::methods_probe(target);
        let result = SshProcess::run(&self.bins.ssh, &args, None, &[], SCAN_TIMEOUT, None)
            .await
            .ok()?;
        SshErrors::methods(&result.errors)
    }

    pub fn trust(&self, line: &str) -> Result<(), RemoteFailure> {
        match self.pins.status(line) {
            PinStatus::Same => Ok(()),
            PinStatus::Changed => Err(RemoteFailure::HostKeyChanged),
            PinStatus::New => self.pins.pin(line).map_err(|_| RemoteFailure::NoSsh),
        }
    }

    pub async fn credentials(&self, login: &Login) -> Result<SshCredentials, RemoteFailure> {
        match login {
            Login::Password(password) => {
                let askpass = self.askpass().map_err(|_| RemoteFailure::NoSsh)?;
                Ok(SshCredentials {
                    auth: SshAuth::Password,
                    environment: vec![
                        ("SSH_ASKPASS".to_owned(), askpass),
                        ("SSH_ASKPASS_REQUIRE".to_owned(), "force".to_owned()),
                        ("METASERVICE_SSH_PASSWORD".to_owned(), password.clone()),
                    ],
                })
            }
            Login::ParentKey => {
                let key = self.parent_key()?;
                self.key_credentials(&key).await
            }
        }
    }

    pub async fn key_credentials(&self, key: &RemoteKey) -> Result<SshCredentials, RemoteFailure> {
        let private_key = self
            .secrets
            .open(&key.private_sealed)
            .map_err(|_| RemoteFailure::NoSsh)?;
        self.agent
            .add(&private_key, &key.name)
            .await
            .map_err(|_| RemoteFailure::NoSsh)?;
        let socket = self.agent.ensure_running().map_err(|_| RemoteFailure::NoSsh)?;
        let pub_path = self.public_key_file(key).map_err(|_| RemoteFailure::NoSsh)?;
        Ok(SshCredentials {
            auth: SshAuth::Key { path: pub_path },
            environment: vec![("SSH_AUTH_SOCK".to_owned(), socket)],
        })
    }

    pub fn parent_key(&self) -> Result<RemoteKey, RemoteFailure> {
        self.get_or_create_key(PARENT_KEY_NAME, "metaservice-parent")
    }

    pub fn machine_key(&self, machine: &str) -> Result<RemoteKey, RemoteFailure> {
        let name = format!("machine:{machine}");
        self.get_or_create_key(&name, &PlanScripts::key_marker(machine))
    }

    /// Unloads key from agent and evicts cache BEFORE deleting from DB.
    pub async fn machine_key_remove(&self, machine: &str) -> Result<(), RemoteFailure> {
        let name = format!("machine:{machine}");
        if let Ok(Some(key)) = self.keys.get(&name) {
            let _ = self.agent.remove(&key.public_key, &name).await;
        }
        let _ = self.keys.remove(&name);
        Ok(())
    }

    fn get_or_create_key(&self, name: &str, comment: &str) -> Result<RemoteKey, RemoteFailure> {
        if let Ok(Some(existing)) = self.keys.get(name) {
            return Ok(existing);
        }
        let pair = OpenSshKey::generate_ed25519(comment);
        let sealed = self
            .secrets
            .seal(&pair.private_key)
            .map_err(|_| RemoteFailure::NoSsh)?;
        let record = RemoteKey {
            name: name.to_owned(),
            public_key: pair.public_key,
            private_sealed: sealed,
        };
        let _ = self.keys.add_if_missing(&record, self.clock.now_secs());
        self.keys
            .get(name)
            .ok()
            .flatten()
            .ok_or(RemoteFailure::NoSsh)
    }

    pub async fn run(
        &self,
        script: &str,
        target: &RemoteTarget,
        credentials: &SshCredentials,
        timeout: Duration,
        reverse_port: Option<i64>,
    ) -> Result<SshResult, RemoteFailure> {
        let cmd = vec!["sh".to_owned(), "-s".to_owned()];
        self.ssh(target, credentials, &cmd, script.as_bytes(), timeout, reverse_port)
            .await
    }

    /// Same as `run`, but a failed reverse forward does not abort the session.
    /// Used by enroll: a stale helper session can still hold the listen port,
    /// and the helper makes its own strict tunnel once installed.
    pub async fn run_lenient(
        &self,
        script: &str,
        target: &RemoteTarget,
        credentials: &SshCredentials,
        timeout: Duration,
        reverse_port: Option<i64>,
    ) -> Result<SshResult, RemoteFailure> {
        let cmd = vec!["sh".to_owned(), "-s".to_owned()];
        let args = SshArguments::login_lenient(
            target,
            &credentials.auth,
            &self.pins.path_str(),
            &cmd,
            reverse_port,
        );
        SshProcess::run(
            &self.bins.ssh,
            &args,
            Some(script.as_bytes()),
            &credentials.environment,
            timeout,
            Some(SSH_OUTPUT_LIMIT),
        )
        .await
        .map_err(|e| match e {
            SshProcessFailure::TimedOut => RemoteFailure::TimedOut,
            _ => RemoteFailure::NoSsh,
        })
    }

    pub async fn run_command(
        &self,
        command: &str,
        input: &[u8],
        target: &RemoteTarget,
        credentials: &SshCredentials,
        timeout: Duration,
    ) -> Result<SshResult, RemoteFailure> {
        let cmd = vec![command.to_owned()];
        self.ssh(target, credentials, &cmd, input, timeout, None).await
    }

    pub async fn send_file(
        &self,
        local_path: &Path,
        remote_path: &str,
        target: &RemoteTarget,
        credentials: &SshCredentials,
        timeout: Duration,
    ) -> Result<SshResult, RemoteFailure> {
        let content = fs::read(local_path).map_err(|_| RemoteFailure::NoAnswer)?;
        let cmd = vec![format!("umask 077; cat > {}", Shell::quote(remote_path))];
        self.ssh(target, credentials, &cmd, &content, timeout, None)
            .await
    }

    async fn ssh(
        &self,
        target: &RemoteTarget,
        credentials: &SshCredentials,
        command: &[String],
        input: &[u8],
        timeout: Duration,
        reverse_port: Option<i64>,
    ) -> Result<SshResult, RemoteFailure> {
        let args = SshArguments::login(
            target,
            &credentials.auth,
            &self.pins.path_str(),
            command,
            reverse_port,
        );
        SshProcess::run(
            &self.bins.ssh,
            &args,
            Some(input),
            &credentials.environment,
            timeout,
            Some(SSH_OUTPUT_LIMIT),
        )
        .await
        .map_err(|e| match e {
            SshProcessFailure::TimedOut => RemoteFailure::TimedOut,
            _ => RemoteFailure::NoSsh,
        })
    }

    fn askpass(&self) -> std::io::Result<String> {
        self.ensure_directory()?;
        let path = self.directory.join("askpass.sh");
        if is_executable(&path) {
            return Ok(path.to_string_lossy().into_owned());
        }
        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(ASKPASS_MODE)
            .open(&path)?;
        file.write_all(ASKPASS_SCRIPT.as_bytes())?;
        fs::set_permissions(&path, fs::Permissions::from_mode(ASKPASS_MODE))?;
        Ok(path.to_string_lossy().into_owned())
    }

    fn public_key_file(&self, key: &RemoteKey) -> std::io::Result<String> {
        self.ensure_directory()?;
        let safe_name = key.name.replace(':', "-");
        let path = self.directory.join(format!("{safe_name}.pub"));
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, format!("{}\n", key.public_key))?;
        fs::rename(&tmp, &path)?;
        Ok(path.to_string_lossy().into_owned())
    }

    fn ensure_directory(&self) -> std::io::Result<()> {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true).mode(SSH_DIR_MODE);
        builder.create(&self.directory)
    }
}
