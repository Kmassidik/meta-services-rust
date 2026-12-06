//! Per-VM app installation service and background applier (`Apps/AppService.swift` + `AppApplier.swift`).

use crate::agent_client::{AgentCall, AgentClient};
use crate::http::ApiFailure;
use ms_core::Clock;
use parking_lot::Mutex;
use root_core::{AppCatalog, AppInstallOutcome as CoreOutcome};
use root_store::{
    AppFinish, AppInstallOutcome as StoreOutcome, AppPhase, AppRecord, AppStateStore, AuditStore,
    MachineError, MachineStore, WorkloadSummary,
};
use serde::Serialize;
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

pub const APP_CALL_TIMEOUT_SECONDS: u64 = 25 * 60;
const RUNNING_STATE: &str = "running";
const AUDIT_INSTALL_ACTION: &str = "app.install";

/// Panel-facing view of a VM's app state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AppView {
    pub app: Option<String>,
    pub state: String,
    pub message: Option<String>,
    pub log_tail: Vec<String>,
    pub version: Option<String>,
    pub started_at: Option<i64>,
}

impl AppView {
    pub fn none() -> Self {
        Self {
            app: None,
            state: AppPhase::None.as_str().to_owned(),
            message: None,
            log_tail: Vec::new(),
            version: None,
            started_at: None,
        }
    }

    pub fn from_record(stored: &AppRecord, now: i64) -> Self {
        let record = stored.at_time(now);
        Self {
            app: Some(record.app),
            state: record.phase.as_str().to_owned(),
            message: record.message,
            log_tail: record.log_tail,
            version: record.version,
            started_at: record.started_at,
        }
    }
}

fn map_outcome(outcome: CoreOutcome) -> StoreOutcome {
    match outcome {
        CoreOutcome::Installed { version, installer_sha256, changed } => {
            StoreOutcome::Installed { version, installer_sha256, changed }
        }
        CoreOutcome::Failed { message, log_tail } => StoreOutcome::Failed { message, log_tail },
        CoreOutcome::HelperTooOld => StoreOutcome::HelperTooOld,
        CoreOutcome::NotDone => StoreOutcome::NotDone,
    }
}

#[derive(Clone)]
pub struct AppService {
    machines: MachineStore,
    apps: AppStateStore,
    audit: AuditStore,
    client: AgentClient,
    clock: Arc<dyn Clock>,
    running: Arc<Mutex<HashSet<String>>>,
}

impl AppService {
    pub fn new(
        machines: MachineStore,
        apps: AppStateStore,
        audit: AuditStore,
        client: AgentClient,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            machines,
            apps,
            audit,
            client,
            clock,
            running: Arc::new(Mutex::new(HashSet::new())),
        }
    }

    pub fn forget(&self, workload: &str, machine: &str) {
        let _ = self.apps.forget(workload, machine);
    }

    pub fn view(&self, machine: &str, workload: &str) -> Result<AppView, ApiFailure> {
        let _ = self.require_vm(machine, workload)?;
        self.current_view(machine, workload)
    }

    pub fn retry(&self, actor: &str, machine: &str, workload: &str) -> Result<AppView, ApiFailure> {
        let vm = self.require_vm(machine, workload)?;
        if self.apps.record(workload, machine)?.is_none() {
            return Err(ApiFailure::conflict("no_app", "This VM has no app to set up."));
        }
        if vm.state != RUNNING_STATE {
            return Err(ApiFailure::conflict("not_running", "Start the VM first, then try again."));
        }
        let mut detail = HashMap::new();
        detail.insert("workload".to_owned(), workload.to_owned());
        self.audit.record(actor, "app.retry", Some(machine), &detail, self.clock.now_secs())?;
        self.start_install(machine.to_owned(), workload.to_owned());
        self.current_view(machine, workload)
    }

    pub fn created(&self, app: &str, machine: &str, workload: &str) {
        if !AppCatalog::is_app(app) {
            return;
        }
        if self.apps.record_intent(app, workload, machine, self.clock.now_secs()).is_err() {
            return;
        }
        self.start_install(machine.to_owned(), workload.to_owned());
    }

    /// Heartbeat hook: starts installs for running VMs that have pending app intents.
    pub fn start_pending(&self, machine: &str) {
        let Ok(pending) = self.apps.pending_workloads(machine, self.clock.now_secs()) else {
            return;
        };
        for workload in pending {
            let is_running = self
                .require_vm(machine, &workload)
                .map(|vm| vm.state == RUNNING_STATE)
                .unwrap_or(false);
            if is_running {
                self.start_install(machine.to_owned(), workload);
            }
        }
    }

    fn start_install(&self, machine: String, workload: String) {
        let Ok(Some(record)) = self.apps.record(&workload, &machine) else {
            return;
        };
        let key = format!("{machine}/{workload}");
        if !self.running.lock().insert(key.clone()) {
            return;
        }
        if self.apps.begin(&workload, &machine, self.clock.now_secs()).is_err() {
            self.running.lock().remove(&key);
            return;
        }
        let svc = self.clone();
        let app = record.app;
        tokio::spawn(async move {
            svc.run_install(&app, &machine, &workload).await;
            svc.running.lock().remove(&key);
        });
    }

    async fn run_install(&self, app: &str, machine: &str, workload: &str) {
        let path = format!("/v1/workloads/{workload}/app");
        let call = AgentCall {
            body: Some(json!({ "app": app })),
            timeout: Some(Duration::from_secs(APP_CALL_TIMEOUT_SECONDS)),
            ..Default::default()
        };
        let reply = self.client.call(machine, "PUT", &path, call).await.ok();
        let status = reply.as_ref().map(|r| r.status);
        let json_body = reply.as_ref().and_then(|r| r.json.as_ref());
        let outcome = CoreOutcome::read(status, json_body, app);
        let finish = AppFinish::from(map_outcome(outcome));
        let _ = self.apps.finish(workload, machine, &finish, self.clock.now_secs());
        self.record_audit(&finish, app, machine, workload);
    }

    fn record_audit(&self, finish: &AppFinish, app: &str, machine: &str, workload: &str) {
        let Some(result) = finish.audit_result() else {
            return;
        };
        let mut detail = HashMap::new();
        detail.insert("workload".to_owned(), workload.to_owned());
        detail.insert("app".to_owned(), app.to_owned());
        detail.insert("result".to_owned(), result.to_owned());
        if let Some(sha) = finish.installer_sha256() {
            detail.insert("installer_sha256".to_owned(), sha.to_owned());
        }
        let _ = self.audit.record("root", AUDIT_INSTALL_ACTION, Some(machine), &detail, self.clock.now_secs());
    }

    fn current_view(&self, machine: &str, workload: &str) -> Result<AppView, ApiFailure> {
        let Some(record) = self.apps.record(workload, machine)? else {
            return Ok(AppView::none());
        };
        Ok(AppView::from_record(&record, self.clock.now_secs()))
    }

    fn require_vm(&self, machine: &str, workload: &str) -> Result<WorkloadSummary, ApiFailure> {
        let known = match self.machines.get(machine, self.clock.now_secs()) {
            Ok(m) => m,
            Err(MachineError::NotFound) => return Err(ApiFailure::not_found()),
            Err(MachineError::Database(e)) => return Err(ApiFailure::from(e)),
            Err(_) => return Err(ApiFailure::internal()),
        };
        known
            .workloads
            .into_iter()
            .find(|w| w.id == workload)
            .ok_or_else(ApiFailure::not_found)
    }
}
