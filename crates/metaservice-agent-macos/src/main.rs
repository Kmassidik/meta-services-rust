//! MetaService Agent for macOS CLI entrypoint.

use std::path::PathBuf;
use std::sync::Arc;
use metaservice_agent_macos::apple_container::{
    AppleContainerEngine, ContainerEngine, SimulatedEngine,
};
use metaservice_agent_macos::autostart::AutostartPlist;
use metaservice_agent_macos::config::{
    parse_cli_args, AutostartAction, CliCommand, RunConfig, DEFAULT_LISTEN_ADDR, SIMULATED_ENGINE,
};
use metaservice_agent_macos::ext4_export::export_ext4_to_tar;
use metaservice_agent_macos::http::{build_router, AppState};
use metaservice_agent_macos::security::{default_ssh_log_path, SshFileTailSource};
use metaservice_agent_macos::state_files::StateFiles;

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = match parse_cli_args(&args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(2);
        }
    };

    let res = match cmd {
        CliCommand::Run(cfg) => run_server(cfg).await,
        CliCommand::Enroll(cfg) => run_enroll(cfg),
        CliCommand::Autostart { action, box_dir } => run_autostart(action, box_dir),
        CliCommand::SecurityDump { state_dir, log_path } => run_security_dump(state_dir, log_path),
        CliCommand::ExportRootfs { ext4_path, tar_path } => {
            export_ext4_to_tar(&ext4_path, &tar_path).map(|n| {
                println!("exported {n} entries to {}", tar_path.display());
            })
        }
    };

    if let Err(e) = res {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

/// The enroll record (`agent.json`) - the parent URL under either key:
/// `parentUrl` (Rust enroll) or `root` (older enroll records).
#[derive(Debug, Clone, serde::Deserialize)]
struct ParentMeta {
    #[serde(default, alias = "root")]
    parent_url: String,
    #[serde(default)]
    name: String,
}

/// The port this helper serves on (matches the launchd plist `--listen`).
const AGENT_PORT: u16 = 9101;

async fn run_server(cfg: RunConfig) -> Result<(), String> {
    let state_files = StateFiles::new(cfg.state_dir.clone());
    state_files.ensure_layout()?;
    state_files.write_pid()?;
    let token = state_files.read_or_create_token(&state_files.agent_token_path())?;
    let _cmd_token = state_files.read_or_create_token(&state_files.command_token_path())?;

    // Heartbeat push: tell the parent we are alive every 15 s (the panel's
    // online/offline marker keys off this). The parent URL comes from the
    // enroll record (agent.json); without it the helper still serves locally.
    let parent_url = state_files
        .read_json::<ParentMeta>(&(cfg.state_dir.join("agent.json")))
        .map(|meta| meta.parent_url)
        .unwrap_or_default();
    if !parent_url.is_empty() {
        let client = reqwest::Client::new();
        let beat_token = state_files
            .read_or_create_token(&state_files.agent_token_path())
            .unwrap_or_else(|e| panic!("agent token: {e}"));
        let agent_port: u16 = cfg
            .listen
            .rsplit(':')
            .next()
            .and_then(|p| p.parse().ok())
            .unwrap_or(9101);
        tokio::spawn(metaservice_agent_macos::heartbeat::spawn_loop(
            client,
            parent_url,
            beat_token,
            agent_port,
        ));
    }

    let engine: Arc<dyn ContainerEngine> = if cfg.engine == SIMULATED_ENGINE {
        Arc::new(SimulatedEngine::new())
    } else {
        Arc::new(AppleContainerEngine::new(cfg.container_bin))
    };

    let state = AppState::new(engine, state_files, token, cfg.ssh_log_path);
    let router = build_router(state);

    let listener = tokio::net::TcpListener::bind(&cfg.listen)
        .await
        .map_err(|e| format!("bind {}: {e}", cfg.listen))?;
    axum::serve(listener, router)
        .await
        .map_err(|e| format!("serve error: {e}"))
}

fn run_enroll(cfg: metaservice_agent_macos::config::EnrollConfig) -> Result<(), String> {
    let sf = StateFiles::new(cfg.state_dir);
    sf.ensure_layout()?;
    let token = sf.read_or_create_token(&sf.agent_token_path())?;
    let meta = serde_json::json!({
        "parentUrl": cfg.parent_url,
        "name": cfg.name.unwrap_or_else(|| "macos-agent".to_string()),
        "enrolled": true,
        "tokenLen": token.len(),
    });
    sf.write_json(&sf.agent_json_path(), &meta)?;
    println!("enrolled state written to {}", sf.agent_json_path().display());
    Ok(())
}

fn run_autostart(action: AutostartAction, box_dir: Option<PathBuf>) -> Result<(), String> {
    let home = std::env::var("HOME")
        .map(PathBuf::from)
        .map_err(|_| "HOME is not set".to_string())?;
    let plist_path = AutostartPlist::default_plist_path(&home);
    let state_dir = box_dir.unwrap_or_else(|| home.join(".metaservice-agent"));
    let bin = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("metaservice-agent-macos"));

    match action {
        AutostartAction::On => {
            let plist = AutostartPlist::build(&bin, &state_dir, DEFAULT_LISTEN_ADDR);
            plist.install(&plist_path)?;
            println!("installed {}", plist_path.display());
        }
        AutostartAction::Off => {
            let removed = AutostartPlist::remove(&plist_path)?;
            println!("removed={removed}");
        }
        AutostartAction::Status => {
            println!("installed={}", plist_path.exists());
        }
    }
    Ok(())
}

fn run_security_dump(_state_dir: PathBuf, log_path: Option<PathBuf>) -> Result<(), String> {
    let src = SshFileTailSource::new(log_path.unwrap_or_else(default_ssh_log_path));
    let (cursor, events) = src.read_since(None)?;
    let out = serde_json::json!({ "cursor": cursor, "events": events });
    println!(
        "{}",
        serde_json::to_string_pretty(&out).map_err(|e| format!("json: {e}"))?
    );
    Ok(())
}
