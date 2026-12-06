//! Keeps the SSH keys an operator gave for a VM and triggers background applies
//! (`SshKeys/SshKeyService.swift` + `SshKeyView.swift`).

use super::applier::SshKeyApplier;
use crate::agent_client::AgentClient;
use crate::http::ApiFailure;
use ms_core::Clock;
use root_core::{SshConnect, SshKeyRules};
use root_store::{
    AuditStore, MachineError, MachineStore, MachineSummary, ParsedSshKey, RemoteMachine,
    RemoteMachineStore, SshKeyError, SshKeyRecord, SshKeyStore, WorkloadSummary,
};
use serde::Serialize;
use std::collections::HashMap;
use std::sync::Arc;

pub const SSHD_UNKNOWN: &str = "unknown";
const RUNNING_STATE: &str = "running";

#[derive(Debug, Clone, Serialize)]
pub struct SshConnectView {
    pub jump: Option<String>,
    pub jump_is_default: bool,
    pub vm_address: Option<String>,
    pub command: Option<String>,
}

impl SshConnectView {
    pub fn build(setting: Option<&str>, office: Option<&RemoteMachine>, vm_address: Option<&str>) -> Self {
        let office_tuple = office.map(|o| (o.ssh_user.as_str(), o.host.as_str(), o.ssh_port));
        let (jump, jump_is_default) = SshConnect::resolve_jump(setting, office_tuple);
        let address = vm_address.filter(|a| SshConnect::is_valid_vm_address(a)).map(str::to_owned);
        let command = SshConnect::command(jump.as_deref(), address.as_deref());
        Self { jump, jump_is_default, vm_address: address, command }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SshKeyView {
    pub keys: Vec<SshKeyRecord>,
    pub applied: bool,
    pub sshd: String,
    pub sshd_state: String,
    pub sshd_message: Option<String>,
    pub connect: SshConnectView,
}

#[derive(Clone)]
pub struct SshKeyService {
    machines: MachineStore,
    remote_machines: RemoteMachineStore,
    keys: SshKeyStore,
    audit: AuditStore,
    applier: SshKeyApplier,
    clock: Arc<dyn Clock>,
}

impl SshKeyService {
    pub fn new(
        machines: MachineStore,
        remote_machines: RemoteMachineStore,
        keys: SshKeyStore,
        audit: AuditStore,
        client: AgentClient,
        clock: Arc<dyn Clock>,
    ) -> Self {
        let applier = SshKeyApplier::new(keys.clone(), client, clock.clone());
        Self { machines, remote_machines, keys, audit, applier, clock }
    }

    pub fn view(&self, machine: &str, workload: &str) -> Result<SshKeyView, ApiFailure> {
        self.current_view(machine, workload)
    }

    pub fn add(
        &self,
        actor: &str,
        machine: &str,
        workload: &str,
        public_key: &str,
    ) -> Result<SshKeyView, ApiFailure> {
        let (_, vm) = self.require_machine_and_vm(machine, workload)?;
        let parsed = SshKeyRules::parse(public_key).map_err(|e| ApiFailure::invalid(e.message))?;
        let store_key = ParsedSshKey {
            key_type: parsed.key_type,
            blob: parsed.blob,
            comment: parsed.comment,
            fingerprint: parsed.fingerprint.clone(),
        };
        let id = new_key_id();
        let now = self.clock.now_secs();
        map_store(self.keys.add(&store_key, &id, workload, machine, now))?;
        let mut detail = HashMap::new();
        detail.insert("workload".to_owned(), workload.to_owned());
        detail.insert("fingerprint".to_owned(), parsed.fingerprint);
        self.audit.record(actor, "ssh_key.add", Some(machine), &detail, now)?;
        if vm.state == RUNNING_STATE {
            self.applier.start(machine, workload);
        }
        self.current_view(machine, workload)
    }

    pub fn remove(
        &self,
        actor: &str,
        machine: &str,
        workload: &str,
        id: &str,
    ) -> Result<SshKeyView, ApiFailure> {
        let (_, vm) = self.require_machine_and_vm(machine, workload)?;
        let fingerprint = map_store(self.keys.remove(id, workload, machine))?;
        let now = self.clock.now_secs();
        let mut detail = HashMap::new();
        detail.insert("workload".to_owned(), workload.to_owned());
        detail.insert("fingerprint".to_owned(), fingerprint);
        self.audit.record(actor, "ssh_key.remove", Some(machine), &detail, now)?;
        if vm.state == RUNNING_STATE {
            self.applier.start(machine, workload);
        }
        self.current_view(machine, workload)
    }

    pub fn retry(&self, actor: &str, machine: &str, workload: &str) -> Result<SshKeyView, ApiFailure> {
        let (_, vm) = self.require_machine_and_vm(machine, workload)?;
        if vm.state != RUNNING_STATE {
            return Err(ApiFailure::conflict("not_running", "Start the VM first, then try again."));
        }
        let mut detail = HashMap::new();
        detail.insert("workload".to_owned(), workload.to_owned());
        self.audit.record(actor, "ssh_key.retry", Some(machine), &detail, self.clock.now_secs())?;
        self.applier.start(machine, workload);
        self.current_view(machine, workload)
    }

    /// Called on heartbeat: starts an apply for each running VM with pending keys.
    pub fn apply_pending(&self, machine: &str) {
        let Ok(pending) = self.keys.pending_workloads(machine, self.clock.now_secs()) else {
            return;
        };
        for workload in pending {
            let running = self
                .require_machine_and_vm(machine, &workload)
                .is_ok_and(|(_, vm)| vm.state == RUNNING_STATE);
            if running {
                self.applier.start(machine, &workload);
            }
        }
    }

    fn current_view(&self, machine: &str, workload: &str) -> Result<SshKeyView, ApiFailure> {
        let (_, vm) = self.require_machine_and_vm(machine, workload)?;
        let state = self.keys.state(workload, machine)?;
        let progress = self.keys.progress(workload, machine)?.at_time(self.clock.now_secs());
        let office = self.remote_machines.get(machine)?;
        Ok(SshKeyView {
            keys: self.keys.list(workload, machine)?,
            applied: state.applied,
            sshd: state.sshd.unwrap_or_else(|| SSHD_UNKNOWN.to_owned()),
            sshd_state: progress.phase.as_str().to_owned(),
            sshd_message: progress.message,
            connect: SshConnectView::build(None, office.as_ref(), vm.address.as_deref()),
        })
    }

    fn require_machine_and_vm(
        &self,
        machine: &str,
        workload: &str,
    ) -> Result<(MachineSummary, WorkloadSummary), ApiFailure> {
        let known = match self.machines.get(machine, self.clock.now_secs()) {
            Ok(m) => m,
            Err(MachineError::NotFound) => return Err(ApiFailure::not_found()),
            Err(MachineError::Database(e)) => return Err(ApiFailure::from(e)),
            Err(_) => return Err(ApiFailure::internal()),
        };
        let Some(vm) = known.workloads.iter().find(|w| w.id == workload).cloned() else {
            return Err(ApiFailure::not_found());
        };
        Ok((known, vm))
    }
}

fn map_store<T>(res: Result<T, SshKeyError>) -> Result<T, ApiFailure> {
    match res {
        Ok(v) => Ok(v),
        Err(SshKeyError::Duplicate) => {
            Err(ApiFailure::conflict("duplicate_key", "This key is already on this VM."))
        }
        Err(SshKeyError::TooMany) => Err(ApiFailure::conflict(
            "too_many_keys",
            &format!("A VM can have at most {} keys. Remove one first.", SshKeyRules::MAX_KEYS_PER_VM),
        )),
        Err(SshKeyError::NotFound) => Err(ApiFailure::not_found()),
        Err(SshKeyError::Database(e)) => Err(ApiFailure::from(e)),
    }
}

fn new_key_id() -> String {
    ms_core::Ids::prefixed("key", 20)
}
