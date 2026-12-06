//! MetaService operational CLI entrypoint.
use metaservice_cli::{bundle_chat, check_env, healthcheck, remote, verify_builds};
use std::path::PathBuf;
use std::process::ExitCode;

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match dispatch(&args).await {
        Ok(code) => ExitCode::from(code as u8),
        Err((code, msg)) => {
            eprintln!("error: {msg}");
            ExitCode::from(code as u8)
        }
    }
}

async fn dispatch(args: &[String]) -> Result<i32, (i32, String)> {
    let Some(cmd) = args.first().map(String::as_str) else {
        print_usage();
        return Err((1, "missing command".into()));
    };
    let rest = &args[1..];
    match cmd {
        "check-env" => cmd_check_env(rest),
        "remote" => cmd_remote(rest).await,
        "bundle-chat" => cmd_bundle_chat(rest),
        "verify-builds" => cmd_verify_builds(rest),
        "healthcheck" => cmd_healthcheck(rest).await,
        "--help" | "-h" => {
            print_usage();
            Ok(0)
        }
        other => Err((1, format!("unknown command: {other}"))),
    }
}

fn cmd_check_env(args: &[String]) -> Result<i32, (i32, String)> {
    let env_file = flag_value(args, "--env-file").unwrap_or_else(|| check_env::DEFAULT_ENV_FILE.to_string());
    let report = check_env::check_env_file(&PathBuf::from(&env_file));
    if !report.is_ok() {
        for err in &report.errors {
            eprintln!("  - {err}");
        }
        return Err((1, format!("env check failed ({} error(s))", report.errors.len())));
    }
    println!("env check ok ({} keys validated)", report.checked_keys);
    Ok(0)
}

async fn cmd_remote(args: &[String]) -> Result<i32, (i32, String)> {
    let Some(sub) = args.first().map(String::as_str) else {
        return Err((1, "remote requires subcommand: check | plan | up | status | down".into()));
    };
    let cfg = remote_config_from_env().map_err(|e| (1, e))?;
    let client = remote::CfClient::new(cfg).map_err(|e| (e.exit_code(), e.to_string()))?;
    match sub {
        "check" => {
            let msg = client.check().await.map_err(|e| (e.exit_code(), e.to_string()))?;
            println!("{msg}");
            Ok(0)
        }
        "plan" => {
            println!("{}", client.plan());
            Ok(0)
        }
        "up" => {
            let state = client.up().await.map_err(|e| (e.exit_code(), e.to_string()))?;
            println!("remote up: {} (tunnel {:?})", state.hostname, state.tunnel_id);
            Ok(0)
        }
        "status" => {
            let val = client.status().await.map_err(|e| (e.exit_code(), e.to_string()))?;
            println!("{}", serde_json::to_string_pretty(&val).unwrap_or_default());
            Ok(0)
        }
        "down" => {
            client.down().await.map_err(|e| (e.exit_code(), e.to_string()))?;
            println!("remote down complete");
            Ok(0)
        }
        other => Err((1, format!("unknown remote subcommand: {other}"))),
    }
}

fn cmd_bundle_chat(args: &[String]) -> Result<i32, (i32, String)> {
    let src = flag_value(args, "--src").unwrap_or_else(|| bundle_chat::DEFAULT_BUNDLE_SRC.to_string());
    let out = flag_value(args, "--out").unwrap_or_else(|| bundle_chat::DEFAULT_BUNDLE_OUT.to_string());
    let res = bundle_chat::build_bundle(&PathBuf::from(src), &PathBuf::from(out), "chat").map_err(|e| (1, e))?;
    println!("{}  {} ({} files)", res.sha256_hex, res.archive_path.display(), res.file_count);
    Ok(0)
}

fn cmd_verify_builds(args: &[String]) -> Result<i32, (i32, String)> {
    let dir = flag_value(args, "--dir").unwrap_or_else(|| verify_builds::DEFAULT_BUILDS_DIR.to_string());
    let write = args.iter().any(|a| a == "--write");
    let rep = verify_builds::verify_builds(&PathBuf::from(dir), write).map_err(|e| (1, e))?;
    let action = if rep.wrote_checksums { "wrote SHA256SUMS" } else { "verified SHA256SUMS" };
    println!("verify-builds ok: {} files ({action})", rep.files_checked);
    Ok(0)
}

async fn cmd_healthcheck(args: &[String]) -> Result<i32, (i32, String)> {
    let Some(url) = args.first() else {
        return Err((1, "healthcheck requires <url>".into()));
    };
    healthcheck::run_healthcheck(url).await.map_err(|e| (1, e))?;
    Ok(0)
}

fn remote_config_from_env() -> Result<remote::RemoteConfig, String> {
    let req = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty()).ok_or_else(|| format!("missing env var {k}"));
    Ok(remote::RemoteConfig {
        api_base: std::env::var("CLOUDFLARE_API_BASE").unwrap_or_else(|_| remote::DEFAULT_CF_API_BASE.to_string()),
        api_token: req("CLOUDFLARE_API_TOKEN")?,
        account_id: req("CLOUDFLARE_ACCOUNT_ID")?,
        zone_id: req("CLOUDFLARE_ZONE_ID")?,
        hostname: req("REMOTE_HOSTNAME")?,
        service_url: std::env::var("REMOTE_SERVICE_URL").unwrap_or_else(|_| remote::DEFAULT_SERVICE_URL.to_string()),
        tunnel_name: std::env::var("REMOTE_TUNNEL_NAME").unwrap_or_else(|_| remote::DEFAULT_TUNNEL_NAME.to_string()),
        state_dir: PathBuf::from(std::env::var("METASERVICE_STATE_DIR").unwrap_or_else(|_| remote::DEFAULT_STATE_DIR.to_string())),
    })
}

fn flag_value(args: &[String], flag: &str) -> Option<String> {
    let idx = args.iter().position(|a| a == flag)?;
    args.get(idx + 1).cloned()
}

fn print_usage() {
    println!("metaservice-cli {}", ms_core::CONTRACT_VERSION);
    println!("Commands: check-env | remote {{check,plan,up,status,down}} | bundle-chat | verify-builds | healthcheck <url>");
}
