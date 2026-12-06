//! Keeps every machine and workload that already has the chat bundle on the pinned version
//! (`ChatBundle/BundleService.swift` + `ChatBundle/BundleAutoPin.swift`).

use crate::http::ApiFailure;
use ms_core::Clock;
use root_core::{BundleCommandFacts, BundleCommandKind, BundleSchedule};
use root_store::{parse_iso_utc, AuditStore, BundleStore, CommandRow, CommandStore, MachineStore, MachineSummary};
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::task::JoinHandle;

pub const AUTO_PIN_ACTOR: &str = "root";
pub const TICK_SECONDS: u64 = 5;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Abstraction over `WorkloadService` for installing/uninstalling chat bundles.
pub trait BundleInstaller: Send + Sync {
    fn install_bundle<'a>(
        &'a self,
        actor: &'a str,
        machine: &'a str,
        workload: Option<&'a str>,
    ) -> BoxFuture<'a, Result<CommandRow, ApiFailure>>;

    fn uninstall_bundle<'a>(
        &'a self,
        actor: &'a str,
        machine: &'a str,
        workload: Option<&'a str>,
    ) -> BoxFuture<'a, Result<CommandRow, ApiFailure>>;
}

/// Default placeholder installer used when no workload service is wired yet.
pub struct NoopBundleInstaller;

impl BundleInstaller for NoopBundleInstaller {
    fn install_bundle<'a>(
        &'a self,
        _actor: &'a str,
        _machine: &'a str,
        _workload: Option<&'a str>,
    ) -> BoxFuture<'a, Result<CommandRow, ApiFailure>> {
        Box::pin(async {
            Err(ApiFailure::new(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "unavailable",
                "bundle installer is not configured",
            ))
        })
    }

    fn uninstall_bundle<'a>(
        &'a self,
        _actor: &'a str,
        _machine: &'a str,
        _workload: Option<&'a str>,
    ) -> BoxFuture<'a, Result<CommandRow, ApiFailure>> {
        Box::pin(async {
            Err(ApiFailure::new(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "unavailable",
                "bundle installer is not configured",
            ))
        })
    }
}

/// With nothing pinned and one chat built, the parent pins that one itself and audits it.
#[derive(Clone)]
pub struct BundleAutoPin {
    pub bundles: BundleStore,
    pub audit: AuditStore,
    pub clock: Arc<dyn Clock>,
}

impl BundleAutoPin {
    pub fn run(&self) -> Result<Option<String>, root_store::BundleError> {
        let now = self.clock.now_secs();
        let Some(version) = self.bundles.pin_the_only_built_version(AUTO_PIN_ACTOR, now)? else {
            return Ok(None);
        };
        let empty = HashMap::new();
        self.audit.record(AUTO_PIN_ACTOR, "bundle.autopin", Some(&version), &empty, now)?;
        Ok(Some(version))
    }
}

/// Periodic 5s reconciler that pushes the pinned chat bundle to stale machines/workloads.
#[derive(Clone)]
pub struct BundleService {
    machines: MachineStore,
    commands: CommandStore,
    bundles: BundleStore,
    installer: Arc<dyn BundleInstaller>,
    auto_pin: BundleAutoPin,
    clock: Arc<dyn Clock>,
}

impl BundleService {
    pub fn new(
        machines: MachineStore,
        commands: CommandStore,
        bundles: BundleStore,
        installer: Arc<dyn BundleInstaller>,
        auto_pin: BundleAutoPin,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self { machines, commands, bundles, installer, auto_pin, clock }
    }

    /// Runs auto-pin once and spawns the 5-second reconciliation loop.
    pub fn start(self) -> JoinHandle<()> {
        if let Err(err) = self.auto_pin.run() {
            eprintln!("metaservice-root: could not pin the built chat: {err}");
        }
        tokio::spawn(async move {
            loop {
                self.reconcile().await;
                tokio::time::sleep(Duration::from_secs(TICK_SECONDS)).await;
            }
        })
    }

    pub async fn reconcile(&self) {
        let Ok(Some(pinned)) = self.bundles.pinned() else {
            return;
        };
        let Ok(list) = self.machines.list(self.clock.now_secs()) else {
            return;
        };
        for machine in list.iter().filter(|m| m.state != "offline") {
            for target in stale_targets(machine, &pinned) {
                if !self.is_due(&machine.id, target.as_deref()) {
                    continue;
                }
                let _ = self.installer.install_bundle(AUTO_PIN_ACTOR, &machine.id, target.as_deref()).await;
            }
        }
    }

    fn is_due(&self, machine: &str, workload: Option<&str>) -> bool {
        let Ok(Some(last)) = self.commands.last_bundle_command(machine, workload) else {
            return true;
        };
        let Some(kind) = BundleCommandKind::from_str_opt(&last.r#type) else {
            return false;
        };
        let finished_at = last.finished_at.as_deref().and_then(parse_iso_utc);
        let facts = BundleCommandFacts { kind, state: last.state, finished_at };
        BundleSchedule::is_due(Some(&facts), self.clock.now_secs())
    }
}

/// Targets on this machine that have some bundle, but not the pinned one. `None` means the machine itself.
pub fn stale_targets(machine: &MachineSummary, pinned: &str) -> Vec<Option<String>> {
    let mut targets = Vec::new();
    if machine.bundle_version.as_deref().is_some_and(|v| v != pinned) {
        targets.push(None);
    }
    for wl in &machine.workloads {
        let stale = wl.state == "running" && wl.bundle_version.as_deref().is_some_and(|v| v != pinned);
        if stale {
            targets.push(Some(wl.id.clone()));
        }
    }
    targets
}
