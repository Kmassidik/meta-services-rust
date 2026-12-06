//! Sends a VM's full key list to its machine's helper and asks it to set up the SSH server
//! as a detached task (`SshKeys/SshKeyApplier.swift`).

use crate::agent_client::{AgentCall, AgentClient};
use ms_core::Clock;
use root_core::{SshApplyOutcome, SshdProgress};
use root_store::{SshKeySnapshot, SshKeyStore};
use serde_json::json;
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const CALL_SECONDS: u64 = 330;
pub const MAX_PASSES: usize = 25;

#[derive(Clone)]
pub struct SshKeyApplier {
    keys: SshKeyStore,
    client: AgentClient,
    clock: Arc<dyn Clock>,
    applying: Arc<Mutex<HashSet<String>>>,
}

impl SshKeyApplier {
    pub fn new(keys: SshKeyStore, client: AgentClient, clock: Arc<dyn Clock>) -> Self {
        Self {
            keys,
            client,
            clock,
            applying: Arc::new(Mutex::new(HashSet::new())),
        }
    }

    /// Marks the VM "installing" and runs the apply in the background.
    pub fn start(&self, machine: &str, workload: &str) {
        if !self.claim(machine, workload) {
            return;
        }
        if self.keys.begin_apply(workload, machine, self.clock.now_secs()).is_err() {
            self.release(machine, workload);
            return;
        }
        let me = self.clone();
        let m = machine.to_owned();
        let w = workload.to_owned();
        tokio::spawn(async move {
            me.run(&m, &w).await;
            me.release(&m, &w);
        });
    }

    /// Runs the apply passes and finishes the "installing" phase.
    pub async fn run(&self, machine: &str, workload: &str) {
        let failure = match self.passes(machine, workload).await {
            Ok(reason) => reason,
            Err(_) => Some(SshdProgress::UNCLEAR_FAILURE_MESSAGE.to_owned()),
        };
        let _ = self
            .keys
            .finish_apply(workload, machine, failure.as_deref(), self.clock.now_secs());
    }

    async fn passes(&self, machine: &str, workload: &str) -> Result<Option<String>, root_store::DatabaseError> {
        for _ in 0..MAX_PASSES {
            let snapshot = self.keys.snapshot(workload, machine)?;
            let outcome = self.send(&snapshot, machine, workload).await;
            if let Some(failure) = self.record(outcome, &snapshot, machine, workload)? {
                return Ok(Some(failure));
            }
            if self.keys.snapshot(workload, machine)?.revision == snapshot.revision {
                return Ok(None);
            }
        }
        Ok(None)
    }

    async fn send(&self, snapshot: &SshKeySnapshot, machine: &str, workload: &str) -> SshApplyOutcome {
        let path = format!("/v1/workloads/{workload}/ssh-keys");
        let call = AgentCall {
            body: Some(json!({ "keys": snapshot.lines, "install_sshd": true })),
            timeout: Some(Duration::from_secs(CALL_SECONDS)),
            ..Default::default()
        };
        let reply = self.client.call(machine, "PUT", &path, call).await.ok();
        SshApplyOutcome::read(
            reply.as_ref().map(|r| r.status),
            reply.as_ref().and_then(|r| r.json.as_ref()),
            snapshot.lines.len(),
        )
    }

    fn record(
        &self,
        outcome: SshApplyOutcome,
        snapshot: &SshKeySnapshot,
        machine: &str,
        workload: &str,
    ) -> Result<Option<String>, root_store::DatabaseError> {
        match outcome {
            SshApplyOutcome::Applied { sshd } => {
                self.keys
                    .record_apply(workload, machine, snapshot.revision, true, sshd.as_deref())?;
                Ok(None)
            }
            SshApplyOutcome::SshdFailed { message } => Ok(Some(message)),
            SshApplyOutcome::HelperTooOld => Ok(Some(SshdProgress::OLD_HELPER_MESSAGE.to_owned())),
            SshApplyOutcome::NotApplied => Ok(None),
        }
    }

    fn claim(&self, machine: &str, workload: &str) -> bool {
        let mut guard = self.applying.lock().unwrap_or_else(|p| p.into_inner());
        guard.insert(format!("{machine}/{workload}"))
    }

    fn release(&self, machine: &str, workload: &str) {
        let mut guard = self.applying.lock().unwrap_or_else(|p| p.into_inner());
        guard.remove(&format!("{machine}/{workload}"));
    }
}
