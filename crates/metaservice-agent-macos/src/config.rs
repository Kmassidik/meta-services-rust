//! CLI configuration and named constants for `metaservice-agent-macos`.

use std::path::PathBuf;

pub const DEFAULT_LISTEN_ADDR: &str = "127.0.0.1:9101";
pub const DEFAULT_STATE_DIR: &str = ".metaservice-agent";
pub const DEFAULT_ENGINE: &str = "apple-container";
pub const SIMULATED_ENGINE: &str = "simulated";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutostartAction {
    On,
    Off,
    Status,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliCommand {
    Run(RunConfig),
    Enroll(EnrollConfig),
    Autostart {
        action: AutostartAction,
        box_dir: Option<PathBuf>,
    },
    SecurityDump {
        state_dir: PathBuf,
        log_path: Option<PathBuf>,
    },
    ExportRootfs {
        ext4_path: PathBuf,
        tar_path: PathBuf,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunConfig {
    pub listen: String,
    pub state_dir: PathBuf,
    pub engine: String,
    pub container_bin: String,
    pub ssh_log_path: PathBuf,
}

impl Default for RunConfig {
    fn default() -> Self {
        Self {
            listen: DEFAULT_LISTEN_ADDR.to_string(),
            state_dir: PathBuf::from(DEFAULT_STATE_DIR),
            engine: DEFAULT_ENGINE.to_string(),
            container_bin: "/usr/local/bin/container".to_string(),
            ssh_log_path: PathBuf::from("/var/log/sshd.log"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnrollConfig {
    pub parent_url: String,
    pub join_token: String,
    pub state_dir: PathBuf,
    pub name: Option<String>,
}

/// Parses CLI arguments into a strongly-typed `CliCommand`.
pub fn parse_cli_args(args: &[String]) -> Result<CliCommand, String> {
    if args.is_empty() {
        return Ok(CliCommand::Run(RunConfig::default()));
    }
    match args[0].as_str() {
        "run" => parse_run_args(&args[1..]).map(CliCommand::Run),
        "enroll" => parse_enroll_args(&args[1..]).map(CliCommand::Enroll),
        "autostart" => parse_autostart_args(&args[1..]),
        "security-dump" => parse_security_dump_args(&args[1..]),
        "--export-rootfs" => parse_export_rootfs_args(&args[1..]),
        other => Err(format!("unknown command: {other}")),
    }
}

fn parse_run_args(args: &[String]) -> Result<RunConfig, String> {
    let mut cfg = RunConfig::default();
    let mut explicit_listen: Option<String> = None;
    let mut bind_host: Option<String> = None;
    let mut bind_port: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        let next = args.get(i + 1).ok_or_else(|| format!("missing value for {flag}"))?;
        match flag {
            "--listen" => explicit_listen = Some(next.clone()),
            "--bind" => bind_host = Some(next.clone()),
            "--port" => bind_port = Some(next.clone()),
            "--state-dir" => cfg.state_dir = PathBuf::from(next),
            "--engine" => cfg.engine = next.clone(),
            "--container-bin" => cfg.container_bin = next.clone(),
            "--ssh-log" => cfg.ssh_log_path = PathBuf::from(next),
            "--chat-port" | "--chat-bind" | "--heartbeat-seconds" => {}
            _ => return Err(format!("unknown run flag: {flag}")),
        }
        i += 2;
    }
    if let Some(listen) = explicit_listen {
        cfg.listen = listen;
    } else if bind_host.is_some() || bind_port.is_some() {
        let host = bind_host.unwrap_or_else(|| "127.0.0.1".to_string());
        let port = bind_port.unwrap_or_else(|| "9101".to_string());
        cfg.listen = format!("{host}:{port}");
    }
    Ok(cfg)
}

fn parse_enroll_args(args: &[String]) -> Result<EnrollConfig, String> {
    let mut parent_url = String::new();
    let mut join_token = String::new();
    let mut state_dir = PathBuf::from(DEFAULT_STATE_DIR);
    let mut name = None;
    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        let next = args.get(i + 1).ok_or_else(|| format!("missing value for {flag}"))?;
        match flag {
            "--parent" => parent_url = next.clone(),
            "--token" => join_token = next.clone(),
            "--state-dir" => state_dir = PathBuf::from(next),
            "--name" => name = Some(next.clone()),
            _ => return Err(format!("unknown enroll flag: {flag}")),
        }
        i += 2;
    }
    if parent_url.is_empty() {
        return Err("enroll requires --parent <url>".to_string());
    }
    if join_token.is_empty() {
        return Err("enroll requires --token <token>".to_string());
    }
    Ok(EnrollConfig {
        parent_url,
        join_token,
        state_dir,
        name,
    })
}

fn parse_autostart_args(args: &[String]) -> Result<CliCommand, String> {
    let verb = args.first().ok_or("autostart requires on|off|status")?;
    let action = match verb.as_str() {
        "on" => AutostartAction::On,
        "off" => AutostartAction::Off,
        "status" => AutostartAction::Status,
        other => return Err(format!("unknown autostart action: {other}")),
    };
    let mut box_dir = None;
    let mut i = 1;
    while i < args.len() {
        let flag = args[i].as_str();
        if flag != "--box" {
            return Err(format!("unknown autostart flag: {flag}"));
        }
        let next = args.get(i + 1).ok_or("missing value for --box")?;
        box_dir = Some(PathBuf::from(next));
        i += 2;
    }
    Ok(CliCommand::Autostart { action, box_dir })
}

fn parse_security_dump_args(args: &[String]) -> Result<CliCommand, String> {
    let mut state_dir = PathBuf::from(DEFAULT_STATE_DIR);
    let mut log_path = None;
    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        let next = args.get(i + 1).ok_or_else(|| format!("missing value for {flag}"))?;
        match flag {
            "--state-dir" => state_dir = PathBuf::from(next),
            "--ssh-log" => log_path = Some(PathBuf::from(next)),
            _ => return Err(format!("unknown security-dump flag: {flag}")),
        }
        i += 2;
    }
    Ok(CliCommand::SecurityDump { state_dir, log_path })
}

fn parse_export_rootfs_args(args: &[String]) -> Result<CliCommand, String> {
    if args.len() != 2 {
        return Err("--export-rootfs requires <ext4> <tar>".to_string());
    }
    Ok(CliCommand::ExportRootfs {
        ext4_path: PathBuf::from(&args[0]),
        tar_path: PathBuf::from(&args[1]),
    })
}
