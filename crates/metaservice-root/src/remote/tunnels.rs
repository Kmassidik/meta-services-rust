//! SSH tunnel port table (`TunnelPorts`) and per-machine supervisor (`TunnelSupervisor`)
//! (`Root/Remote/TunnelPorts.swift` + `Root/Remote/TunnelSupervisor.swift`).

use crate::agent_client::TunnelRoutes;
use crate::remote::host_key_pins::resolve_ipv4;
use crate::remote::ssh_process::{RemoteSsh, SshProcess};
use ms_core::Clock;
use parking_lot::Mutex;
use root_core::remote::remote_target::RemoteTarget;
use root_core::remote::ssh_arguments::{SshArguments, SshAuth};
use root_core::remote::tunnel_backoff::{TunnelBackoff, TunnelState};
use root_store::{iso_utc, RemoteMachine, RemoteMachineStore};
use serde::Serialize;
use std::collections::HashMap;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::process::Command;
use tokio::task::JoinHandle;

const READY_POLL_ATTEMPTS: usize = 50; // 50 * 200ms = 10s
const POLL_INTERVAL: Duration = Duration::from_millis(200);
const HEALTH_INTERVAL: Duration = Duration::from_secs(2);
const CONNECT_TIMEOUT: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RouteEntry {
    Expected,
    Open(u16),
}

/// Tracks which machines require an SSH tunnel and which loopback port is currently open.
pub struct TunnelPorts {
    routes: Mutex<HashMap<String, RouteEntry>>,
}

impl Default for TunnelPorts {
    fn default() -> Self {
        Self::new()
    }
}

impl TunnelPorts {
    pub fn new() -> Self {
        Self {
            routes: Mutex::new(HashMap::new()),
        }
    }

    pub fn expect(&self, machine: &str) {
        let mut map = self.routes.lock();
        map.entry(machine.to_owned()).or_insert(RouteEntry::Expected);
    }

    pub fn open(&self, machine: &str, port: u16) {
        self.routes
            .lock()
            .insert(machine.to_owned(), RouteEntry::Open(port));
    }

    pub fn close(&self, machine: &str) {
        self.routes
            .lock()
            .insert(machine.to_owned(), RouteEntry::Expected);
    }

    pub fn forget(&self, machine: &str) {
        self.routes.lock().remove(machine);
    }
}

impl TunnelRoutes for TunnelPorts {
    fn route(&self, machine: &str) -> Option<Option<u16>> {
        match self.routes.lock().get(machine).copied() {
            None => None,
            Some(RouteEntry::Expected) => Some(None),
            Some(RouteEntry::Open(port)) => Some(Some(port)),
        }
    }
}

fn serialize_tunnel_state<S: serde::Serializer>(
    state: &TunnelState,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(state.raw_value())
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TunnelStatus {
    #[serde(serialize_with = "serialize_tunnel_state")]
    pub state: TunnelState,
    pub since: String,
    pub local_port: Option<u16>,
    pub failures: usize,
}

struct Slot {
    handle: JoinHandle<()>,
    status: TunnelStatus,
}

/// Maintains one detached SSH tunnel loop per `RemoteMachine` that has a key.
pub struct TunnelSupervisor {
    ssh: Arc<RemoteSsh>,
    remote_machines: RemoteMachineStore,
    ports: Arc<TunnelPorts>,
    clock: Arc<dyn Clock>,
    slots: Mutex<HashMap<String, Slot>>,
}

impl TunnelSupervisor {
    pub fn new(
        ssh: Arc<RemoteSsh>,
        remote_machines: RemoteMachineStore,
        ports: Arc<TunnelPorts>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            ssh,
            remote_machines,
            ports,
            clock,
            slots: Mutex::new(HashMap::new()),
        }
    }

    /// Starts tunnels for every stored remote machine with a key.
    pub fn resume(self: &Arc<Self>) {
        let Ok(all) = self.remote_machines.all() else {
            return;
        };
        for record in all {
            if record.key_name.is_some() {
                self.ensure(record);
            }
        }
    }

    pub fn ensure(self: &Arc<Self>, record: RemoteMachine) {
        if record.key_name.is_none() {
            return;
        }
        self.ports.expect(&record.machine);
        let mut guard = self.slots.lock();
        if guard.contains_key(&record.machine) {
            return;
        }
        let initial = self.make_status(TunnelState::Connecting, None, 0);
        let supervisor = Arc::clone(self);
        let machine = record.machine.clone();
        let handle = tokio::spawn(async move {
            supervisor.keep_open(record).await;
        });
        guard.insert(machine, Slot { handle, status: initial });
    }

    pub fn forget(&self, machine: &str) {
        if let Some(slot) = self.slots.lock().remove(machine) {
            slot.handle.abort();
        }
        self.ports.forget(machine);
    }

    pub fn stop_all(&self) {
        let names: Vec<String> = self.slots.lock().keys().cloned().collect();
        for name in names {
            self.forget(&name);
        }
    }

    pub fn status(&self, machine: &str) -> Option<TunnelStatus> {
        self.slots.lock().get(machine).map(|s| s.status.clone())
    }

    pub async fn wait_until_connected(&self, machine: &str, seconds: u64) -> bool {
        let checks = seconds.saturating_mul(5);
        for _ in 0..checks {
            if self
                .status(machine)
                .is_some_and(|s| s.state == TunnelState::Connected)
            {
                return true;
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        }
        false
    }

    async fn keep_open(&self, record: RemoteMachine) {
        let mut failures: usize = 0;
        loop {
            self.update(&record.machine, TunnelState::Connecting, None, failures);
            let was_up = self.open_once(&record).await;
            self.ports.close(&record.machine);
            failures = if was_up { 1 } else { failures.saturating_add(1) };
            self.update(&record.machine, TunnelState::Disconnected, None, failures);
            let delay = TunnelBackoff::delay_after_failures(failures as i64);
            tokio::time::sleep(Duration::from_secs_f64(delay)).await;
        }
    }

    async fn open_once(&self, record: &RemoteMachine) -> bool {
        let Some(key_name) = record.key_name.as_deref() else {
            return false;
        };
        let Ok(Some(key)) = self.ssh.keys.get(key_name) else {
            return false;
        };
        let Ok(target) = RemoteTarget::new(&record.host, Some(record.ssh_port), &record.ssh_user)
        else {
            return false;
        };
        let Ok(credentials) = self.ssh.key_credentials(&key).await else {
            return false;
        };
        let SshAuth::Key { path: key_path } = credentials.auth else {
            return false;
        };
        let Some(local_port) = find_free_loopback_port() else {
            return false;
        };
        let ip = resolve_ipv4(&record.host).unwrap_or_else(|| record.host.clone());
        let args = SshArguments::tunnel(
            &target,
            &key_path,
            &self.ssh.pins.path_str(),
            i64::from(local_port),
            record.agent_port,
            self.ssh.reverse_port(&ip),
        );
        let mut cmd = Command::new(&self.ssh.bins.ssh);
        cmd.args(&args)
            .env_clear()
            .envs(SshProcess::base_environment())
            .envs(credentials.environment)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let Ok(mut child) = cmd.spawn() else {
            return false;
        };

        let up = wait_until_listening(local_port, &mut child).await;
        if up {
            self.ports.open(&record.machine, local_port);
            self.update(&record.machine, TunnelState::Connected, Some(local_port), 0);
            wait_until_gone(local_port, &mut child).await;
        }
        let _ = child.kill().await;
        up
    }

    fn update(&self, machine: &str, state: TunnelState, local_port: Option<u16>, failures: usize) {
        let next = self.make_status(state, local_port, failures);
        if let Some(slot) = self.slots.lock().get_mut(machine) {
            slot.status = next;
        }
    }

    fn make_status(&self, state: TunnelState, local_port: Option<u16>, failures: usize) -> TunnelStatus {
        TunnelStatus {
            state,
            since: iso_utc(self.clock.now_secs()),
            local_port,
            failures,
        }
    }
}

async fn wait_until_listening(port: u16, child: &mut tokio::process::Child) -> bool {
    for _ in 0..READY_POLL_ATTEMPTS {
        if !matches!(child.try_wait(), Ok(None)) {
            return false;
        }
        if accepts_loopback(port) {
            return true;
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }
    false
}

async fn wait_until_gone(port: u16, child: &mut tokio::process::Child) {
    while matches!(child.try_wait(), Ok(None)) {
        tokio::time::sleep(HEALTH_INTERVAL).await;
        if !accepts_loopback(port) {
            let _ = child.kill().await;
            return;
        }
    }
}

fn accepts_loopback(port: u16) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT).is_ok()
}

fn find_free_loopback_port() -> Option<u16> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).ok()?;
    Some(listener.local_addr().ok()?.port())
}
