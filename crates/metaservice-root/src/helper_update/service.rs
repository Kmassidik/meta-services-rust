//! Helper update orchestration (`Update/HelperUpdateService.swift`):
//! 2/min throttle, Share-a-PC `/v1/update` path, and `HelperUpdater` trait for SSH path.

use super::HelperUpdateFailure;
use crate::agent_client::{AgentCall, AgentClient};
use crate::bundle_service::BoxFuture;
use crate::http::ApiFailure;
use axum::http::StatusCode;
use ms_core::{Clock, Throttle};
use root_core::{HelperUpdateResult, HelperUpdateRules};
use root_store::{AuditStore, CommandStore, MachineError, MachineStore, MachineSummary, RemoteMachine, RemoteMachineStore};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const UPDATES_PER_MINUTE: usize = 2;
pub const RATE_WINDOW_SECS: f64 = 60.0;
pub const AUDIT_ACTION: &str = "helper.update";
pub const SHARED_PREFIX: &str = "10.77.0.";
pub const HELPER_PUSH_SECONDS: u64 = 180;
pub const STARTED_RESULT: &str = "started";

#[derive(Debug, Clone)]
pub struct HelperUpdateOffer {
    pub build: String,
    pub path: PathBuf,
}

/// Source of available helper builds keyed by system (`macos-arm64`, `linux-x86_64`, etc.).
pub trait SharedOffers: Send + Sync {
    fn offers(&self) -> HashMap<String, HelperUpdateOffer>;
}

/// Default empty offer source when no builds directory is configured.
pub struct EmptyOffers;

impl SharedOffers for EmptyOffers {
    fn offers(&self) -> HashMap<String, HelperUpdateOffer> {
        HashMap::new()
    }
}

/// SSH update executor for machines added over SSH.
pub trait HelperUpdater: Send + Sync {
    fn replace_over_ssh<'a>(
        &'a self,
        record: &'a RemoteMachine,
        offer: &'a HelperUpdateOffer,
    ) -> BoxFuture<'a, Result<(HelperUpdateResult, String), HelperUpdateFailure>>;
}

/// Placeholder SSH updater until the remote SSH subsystem is wired.
pub struct NoopSshUpdater;

impl HelperUpdater for NoopSshUpdater {
    fn replace_over_ssh<'a>(
        &'a self,
        _record: &'a RemoteMachine,
        _offer: &'a HelperUpdateOffer,
    ) -> BoxFuture<'a, Result<(HelperUpdateResult, String), HelperUpdateFailure>> {
        Box::pin(async { Err(HelperUpdateFailure::LoginNeeded) })
    }
}

pub struct HelperUpdateService {
    clock: Arc<dyn Clock>,
    machines: MachineStore,
    remote_machines: RemoteMachineStore,
    commands: CommandStore,
    audit: AuditStore,
    throttle: Throttle,
    client: AgentClient,
    offers: Arc<dyn SharedOffers>,
    ssh_updater: Arc<dyn HelperUpdater>,
    updating: Mutex<HashSet<String>>,
}

impl HelperUpdateService {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        clock: Arc<dyn Clock>,
        machines: MachineStore,
        remote_machines: RemoteMachineStore,
        commands: CommandStore,
        audit: AuditStore,
        throttle: Throttle,
        client: AgentClient,
        offers: Arc<dyn SharedOffers>,
        ssh_updater: Arc<dyn HelperUpdater>,
    ) -> Self {
        Self {
            clock,
            machines,
            remote_machines,
            commands,
            audit,
            throttle,
            client,
            offers,
            ssh_updater,
            updating: Mutex::new(HashSet::new()),
        }
    }

    pub fn offered_builds(&self) -> HashMap<String, String> {
        self.offers
            .offers()
            .into_iter()
            .map(|(system, offer)| (system, offer.build))
            .collect()
    }

    pub async fn update(&self, id: &str, actor: &str) -> Result<HelperUpdateResult, HelperUpdateFailure> {
        let machine = self.machines.get(id, self.clock.now_secs()).map_err(|e| match e {
            MachineError::NotFound => HelperUpdateFailure::NotFound,
            MachineError::Database(db) => HelperUpdateFailure::Api(ApiFailure::from(db)),
            _ => HelperUpdateFailure::Api(ApiFailure::internal()),
        })?;

        let outcome = self.run_update(&machine).await;
        match &outcome {
            Ok((_answer, code)) => self.record(actor, id, code),
            Err(err) => self.record(actor, id, err.audit_name()),
        }
        outcome.map(|(answer, _)| answer)
    }

    async fn run_update(
        &self,
        machine: &MachineSummary,
    ) -> Result<(HelperUpdateResult, String), HelperUpdateFailure> {
        let key = format!("helper-update:{}", machine.id);
        if !self.throttle.allow(&key, UPDATES_PER_MINUTE, RATE_WINDOW_SECS) {
            return Err(HelperUpdateFailure::TooManyTries);
        }
        let has_remote = self
            .remote_machines
            .get(&machine.id)
            .map_err(|e| HelperUpdateFailure::Api(ApiFailure::from(e)))?
            .is_some();
        let is_shared = !has_remote && machine.ip.as_deref().is_some_and(|ip| ip.starts_with(SHARED_PREFIX));
        if is_shared {
            let answer = self.push_through_helper(machine).await?;
            let code = answer.result.clone();
            return Ok((answer, code));
        }
        // Helper key pairs are tunnel-restricted (command="exit 1"), so SSH can
        // carry commands but not the update session. Prefer the running helper's
        // own self-update through its tunnel; fall back to SSH only when the
        // helper does not answer (stopped, unreachable, old build without
        // /v1/update).
        match self.push_through_helper(machine).await {
            Ok(answer) => {
                let code = answer.result.clone();
                Ok((answer, code))
            }
            Err(HelperUpdateFailure::Api(_)) => {
                // Distinguish "helper said no" (real failure) from "helper not
                // reachable" (fall through to SSH).
                self.perform_ssh(machine).await
            }
            Err(other) => Err(other),
        }
    }

    fn resolve_offer(&self, machine: &MachineSummary) -> Result<HelperUpdateOffer, HelperUpdateFailure> {
        let offers = self.offers.offers();
        let build_map: HashMap<String, String> =
            offers.iter().map(|(k, v)| (k.clone(), v.build.clone())).collect();
        let system = HelperUpdateRules::system(machine.os.as_deref(), machine.arch.as_deref());
        let decision = HelperUpdateRules::decide(
            machine.os.as_deref(),
            machine.arch.as_deref(),
            machine.agent_build.as_deref(),
            &build_map,
        );
        let Some(offer) = system.and_then(|s| offers.get(&s).cloned()) else {
            let reason = decision.reason.unwrap_or_else(|| HelperUpdateRules::NO_BUILD_REASON.to_owned());
            return Err(HelperUpdateFailure::NoBuild(reason));
        };
        if !decision.available {
            return Err(HelperUpdateFailure::UpToDate);
        }
        Ok(offer)
    }

    fn check_not_busy(&self, id: &str) -> Result<(), HelperUpdateFailure> {
        let busy = self
            .commands
            .has_unfinished_order(id)
            .map_err(|e| HelperUpdateFailure::Api(ApiFailure::from(e)))?;
        if busy {
            return Err(HelperUpdateFailure::Busy);
        }
        Ok(())
    }

    fn begin(&self, id: &str) -> Result<(), HelperUpdateFailure> {
        let mut guard = self.updating.lock().unwrap_or_else(|p| p.into_inner());
        if !guard.insert(id.to_owned()) {
            return Err(HelperUpdateFailure::Busy);
        }
        Ok(())
    }

    fn end(&self, id: &str) {
        let mut guard = self.updating.lock().unwrap_or_else(|p| p.into_inner());
        guard.remove(id);
    }

    async fn push_through_helper(&self, machine: &MachineSummary) -> Result<HelperUpdateResult, HelperUpdateFailure> {
        let offer = self.resolve_offer(machine)?;
        self.check_not_busy(&machine.id)?;
        self.begin(&machine.id)?;
        let call = AgentCall {
            body: Some(json!({ "build": offer.build })),
            timeout: Some(Duration::from_secs(HELPER_PUSH_SECONDS)),
            ..Default::default()
        };
        let reply = self.client.call(&machine.id, "POST", "/v1/update", call).await.ok();
        self.end(&machine.id);
        let err_obj = reply
            .as_ref()
            .and_then(|r| r.json.as_ref())
            .and_then(|j| j.get("error"))
            .and_then(Value::as_object);
        let code = err_obj.and_then(|o| o.get("code")).and_then(Value::as_str);
        let msg = err_obj.and_then(|o| o.get("message")).and_then(Value::as_str);
        push_outcome(reply.as_ref().map_or(0, |r| r.status), code, msg).map_err(HelperUpdateFailure::Api)
    }

    async fn perform_ssh(
        &self,
        machine: &MachineSummary,
    ) -> Result<(HelperUpdateResult, String), HelperUpdateFailure> {
        let offer = self.resolve_offer(machine)?;
        let record = self
            .remote_machines
            .get(&machine.id)
            .map_err(|e| HelperUpdateFailure::Api(ApiFailure::from(e)))?
            .ok_or(HelperUpdateFailure::LoginNeeded)?;
        self.check_not_busy(&machine.id)?;
        self.begin(&machine.id)?;
        let res = self.ssh_updater.replace_over_ssh(&record, &offer).await;
        self.end(&machine.id);
        res
    }

    fn record(&self, actor: &str, id: &str, result: &str) {
        let mut detail = HashMap::new();
        detail.insert("result".to_owned(), result.to_owned());
        let _ = self.audit.record(actor, AUDIT_ACTION, Some(id), &detail, self.clock.now_secs());
    }
}

/// Pure mapping of the helper's `/v1/update` HTTP reply into the panel's result.
pub fn push_outcome(
    status: u16,
    error_code: Option<&str>,
    message: Option<&str>,
) -> Result<HelperUpdateResult, ApiFailure> {
    match (status, error_code) {
        (200, _) => Ok(HelperUpdateResult {
            result: STARTED_RESULT.to_owned(),
            message: "The new helper was downloaded and checked. It restarts now and reports its new build within a minute; if it does not come up, the old one is put back.".to_owned(),
        }),
        (409, Some("update_failed")) => Err(ApiFailure::conflict(
            "update_failed",
            message.unwrap_or("the helper could not update itself"),
        )),
        (404, Some("not_joined")) => Err(HelperUpdateFailure::LoginNeeded.into_api()),
        (404, _) => Err(HelperUpdateFailure::OldHelperCannotSelfUpdate.into_api()),
        _ => Err(ApiFailure::new(
            StatusCode::BAD_GATEWAY,
            "unreachable",
            "the computer did not answer, so nothing was changed",
        )),
    }
}
