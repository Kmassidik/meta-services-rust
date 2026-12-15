//! Wires services and the two listeners: operator :9100 and agent :9102.

use crate::config::{ConfigError, RootConfig};
use crate::http::guards::{require_operator_read, require_operator_write};
use crate::http::{health_router, with_agent_layers_stateless, with_core_layers_stateless};
use crate::setup_gate::SetupGate;
use crate::state::{AppState, Services, SECRET_KEY_FILE};
use crate::{
    agent_routes, apps, auth_routes, bundle_routes, external_services, helper_update,
    images_routes, join_share, machine_settings_routes, machines, mcp, monitor,
    notification_routes, office, origin_routes, remote, sandboxes, security, ssh_key_service,
    storage, terminal, ui_routes, workloads,
};
use axum::extract::connect_info::IntoMakeServiceWithConnectInfo;
use axum::middleware::from_fn_with_state;
use axum::Router;
use ms_core::{SecretBox, SystemClock, Throttle};
use root_store::{Database, EnrollmentStore, Migrations, SecurityDatabase};
use std::io::ErrorKind;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::net::TcpListener;

const HELPER_BUILD_PATH: &str = "state/agent-builds/metaservice-agent";

fn operator_service(state: &AppState) -> Arc<machines::OperatorService> {
    Arc::new(machines::OperatorService {
        machines: state.machines.clone(),
        remote_machines: state.remote_machines.clone(),
        enrollments: EnrollmentStore::new(state.database.clone()),
        audit: state.audit.clone(),
        clock: state.clock.clone(),
        removed: Arc::new(machines::NoRemovalHooks),
        offers: Arc::new(remote::AgentBuildOffers::new(state.config.clone())),
    })
}

fn agent_service(state: &AppState) -> Arc<agent_routes::AgentService> {
    Arc::new(agent_routes::AgentService {
        machines: state.machines.clone(),
        enrollments: EnrollmentStore::new(state.database.clone()),
        audit: state.audit.clone(),
        remote_machines: state.remote_machines.clone(),
        secrets: state.secret_box.clone(),
        clock: state.clock.clone(),
        throttle: Throttle::with_clock(state.clock.clone()),
        hooks: Arc::new(agent_routes::NoHooks),
        helper_build: PathBuf::from(HELPER_BUILD_PATH),
    })
}

pub fn operator_router(state: AppState) -> Router {
    let op_svc = operator_service(&state);
    let machine_reads = machines::operator_read_router()
        .with_state(op_svc.clone())
        .route_layer(from_fn_with_state(state.clone(), require_operator_read));
    let machine_writes = machines::operator_write_router()
        .with_state(op_svc)
        .route_layer(from_fn_with_state(state.clone(), require_operator_write));
    let routes = health_router()
        .merge(auth_routes::router())
        .merge(notification_routes::router())
        .merge(origin_routes::router())
        .merge(bundle_routes::operator_router())
        .merge(machine_settings_routes::router())
        .merge(machines::leave::router())
        .merge(helper_update::router())
        .merge(ssh_key_service::router())
        .merge(join_share::router())
        .merge(images_routes::router())
        .merge(remote::router())
        .merge(workloads::router())
        .merge(workloads::gpu_check_router())
        .merge(external_services::router())
        .merge(apps::router())
        .merge(terminal::router())
        .merge(monitor::router())
        .merge(office::router())
        .merge(storage::router())
        .merge(security::router())
        .merge(mcp::router())
        .merge(sandboxes::api_router())
        .merge(sandboxes::panel_router())
        .merge(ui_routes::router())
        .with_state(state.clone())
        .merge(machine_reads)
        .merge(machine_writes);
    with_core_layers_stateless(routes, state.clone()).layer(from_fn_with_state(
        state,
        sandboxes::sandbox_port_middleware,
    ))
}

pub fn agent_router(state: AppState) -> Router {
    let routes = health_router()
        .merge(bundle_routes::agent_router())
        .with_state(state.clone())
        .merge(agent_routes::agent_router().with_state(agent_service(&state)));
    with_agent_layers_stateless(routes, state)
}

fn refuse(text: String) -> ConfigError {
    ConfigError::new(text)
}

/// Opens the databases and the secret key and prepares the first-run gate.
pub fn bootstrap(config: RootConfig) -> Result<AppState, ConfigError> {
    let db_path = Path::new(&config.database_path);
    if let Some(parent) = db_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| refuse(format!("cannot create {}: {e}", parent.display())))?;
    }
    let database = Database::open(db_path).map_err(|e| refuse(format!("cannot open database: {e}")))?;
    Migrations::migrate(&database).map_err(|e| refuse(format!("cannot migrate database: {e}")))?;
    let security_path = SecurityDatabase::path_besides(db_path);
    let security = SecurityDatabase::open(&security_path).map_err(|e| refuse(format!("cannot open security database: {e}")))?;
    let key_path = db_path.parent().unwrap_or(Path::new("")).join(SECRET_KEY_FILE);
    let secret_box = SecretBox::load_or_create(&key_path).map_err(|e| refuse(format!("cannot load secret key: {e}")))?;
    let admin_exists = root_store::AdminStore::new(database.clone()).is_configured();
    let gate = SetupGate::prepare(config.setup_token.clone(), admin_exists, &config.env_file)?;
    let clock = Arc::new(SystemClock::new());
    Ok(Arc::new(Services::new(config, database, security, secret_box, clock, gate)))
}

/// Binds one listener; a taken port is reported as `in use`.
pub async fn bind(host: &str, port: u16) -> Result<TcpListener, ConfigError> {
    match TcpListener::bind((host, port)).await {
        Ok(listener) => Ok(listener),
        Err(error) if error.kind() == ErrorKind::AddrInUse => Err(refuse(format!("port {port} on {host} is in use"))),
        Err(error) => Err(refuse(format!("cannot listen on {host}:{port}: {error}"))),
    }
}

fn into_service(router: Router) -> IntoMakeServiceWithConnectInfo<Router, SocketAddr> {
    router.into_make_service_with_connect_info::<SocketAddr>()
}

async fn serve_one(listener: TcpListener, router: Router) -> std::io::Result<()> {
    axum::serve(listener, into_service(router)).await
}

/// Spawns the Phase 3B background loops (10s stats history, latency prober, 60s net flusher,
/// SNMP office sampler, and 60s security event puller).
pub fn spawn_background_loops(state: &AppState) {
    state.stats_history.clone().spawn_sampler(
        state.machines.clone(),
        state.shared_readings.clone(),
        state.clock.clone(),
        state.net_usage.clone(),
    );
    state.net_usage.clone().spawn_flusher();
    state.latency.clone().spawn_prober();
    state.office.clone().spawn_sampler();
    state.security.clone().spawn_puller();
    state.security_audit.clone().spawn();
}

/// Runs both listeners; if either fails or stops, the other is cancelled.
pub async fn serve_both(operator: TcpListener, agent: TcpListener, state: AppState) -> std::io::Result<()> {
    spawn_background_loops(&state);
    let first = serve_one(operator, operator_router(state.clone()));
    let second = serve_one(agent, agent_router(state));
    tokio::try_join!(first, second).map(|_| ())
}
