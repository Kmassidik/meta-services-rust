//! MetaService Parent entrypoint: `metaservice-root --db X --env-file Y ...`.

use metaservice_root::config::ConfigLoader;
use metaservice_root::server::{bind, bootstrap, serve_both};
use std::process::ExitCode;

const EXIT_FAILURE: u8 = 1;

fn fail(text: impl std::fmt::Display) -> ExitCode {
    eprintln!("{text}");
    ExitCode::from(EXIT_FAILURE)
}

#[tokio::main]
async fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let config = match ConfigLoader::load(&arguments) {
        Ok(config) => config,
        Err(error) => return fail(error),
    };
    let (operator_at, agent_at) = (
        (config.bind.clone(), config.port),
        (config.agent_listen_bind.clone(), config.agent_listen_port),
    );
    let state = match bootstrap(config) {
        Ok(state) => state,
        Err(error) => return fail(error),
    };
    let operator = match bind(&operator_at.0, operator_at.1).await {
        Ok(listener) => listener,
        Err(error) => return fail(error),
    };
    let agent = match bind(&agent_at.0, agent_at.1).await {
        Ok(listener) => listener,
        Err(error) => return fail(error),
    };
    println!("metaservice-root {} operator {}:{} agent {}:{}", ms_core::CONTRACT_VERSION, operator_at.0, operator_at.1, agent_at.0, agent_at.1);
    state.tunnels.start_all();
    let remote_ssh = state.remote_ssh.clone();
    let tunnels = state.tunnels.clone();
    let serving = serve_both(operator, agent, state);
    let code = tokio::select! {
        result = serving => result.map_or_else(fail, |()| ExitCode::SUCCESS),
        _ = shutdown_signal() => ExitCode::SUCCESS,
    };
    tunnels.stop_all();
    remote_ssh.agent.stop();
    code
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        if let Ok(mut sigterm) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = sigterm.recv() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}
