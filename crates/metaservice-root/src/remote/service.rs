//! Connect service: probe host key, verify facts/requirements, and expose parent public key
//! (`Root/Remote/RemoteService.swift` + `Root/Remote/RemoteRecords.swift`).

use crate::config::RootConfig;
use crate::remote::agent_builds::AgentBuilds;
use crate::remote::host_key_pins::PinStatus;
use crate::remote::ssh_process::{RemoteSsh, SshCredentials};
use crate::remote::RemoteFailure;
use ms_core::Clock;
use root_core::installs::{InstallOffer, Requirement};
use root_core::remote::remote_facts::{RemoteFacts, RemoteProbe};
use root_core::remote::remote_login_target::{RemoteLoginTarget, ResolvedLogin, StoredMachine};
use root_core::remote::remote_requests::{Login, VerifyRequest};
use root_core::remote::remote_target::RemoteTarget;
use root_core::remote::remote_verify::RemoteVerify;
use root_core::remote::ssh_errors::SshErrors;
use root_store::{AuditStore, RemoteMachineStore};
use serde::Serialize;
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Duration;

const LOGIN_TIMEOUT: Duration = Duration::from_secs(40);

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeResult {
    pub host: String,
    pub address: String,
    pub key_type: String,
    pub fingerprint: String,
    pub trusted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub login_methods: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FactsView {
    pub os: String,
    pub arch: String,
    pub version: String,
    pub chip: String,
    pub user: String,
    pub home: String,
    pub computer_name: String,
    pub cpu_cores: Option<i64>,
    pub ram_mb: Option<i64>,
    pub disk_free_gb: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyResult {
    pub host: String,
    pub fingerprint: String,
    pub facts: FactsView,
    pub requirements: Vec<Requirement>,
    pub can_add: bool,
    pub isolation: Vec<String>,
    pub system: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub security: Option<serde_json::Value>,
    pub security_fixes: Vec<InstallOffer>,
}

/// Resolves either a typed address or a stored `RemoteMachine` record.
pub fn resolve_login(
    store: &RemoteMachineStore,
    target: &RemoteLoginTarget,
    login: Login,
) -> Result<ResolvedLogin, RemoteFailure> {
    let stored = match target.stored_machine() {
        Some(name) => store
            .stored(name)
            .ok()
            .flatten()
            .map(|s| StoredMachine::new(&s.host, s.port, &s.user, &s.fingerprint)),
        None => None,
    };
    target
        .resolved(login, stored.as_ref())
        .ok_or(RemoteFailure::NotRemote)
}

pub struct RemoteService {
    ssh: Arc<RemoteSsh>,
    config: RootConfig,
    audit: AuditStore,
    clock: Arc<dyn Clock>,
    remote_machines: RemoteMachineStore,
}

impl RemoteService {
    pub fn new(
        ssh: Arc<RemoteSsh>,
        config: RootConfig,
        audit: AuditStore,
        clock: Arc<dyn Clock>,
        remote_machines: RemoteMachineStore,
    ) -> Self {
        Self {
            ssh,
            config,
            audit,
            clock,
            remote_machines,
        }
    }

    pub async fn probe(&self, target: &RemoteTarget, actor: &str) -> Result<ProbeResult, RemoteFailure> {
        let address = self.ssh.allowed_address(target)?;
        let (line, fingerprint) = self.ssh.scan_key(target).await?;
        let status = self.ssh.pins.status(&line);
        if status == PinStatus::Changed {
            return Err(RemoteFailure::HostKeyChanged);
        }
        let key_type = line
            .split_whitespace()
            .nth(1)
            .unwrap_or("ssh-ed25519")
            .to_owned();
        let mut detail = HashMap::new();
        detail.insert("result".to_owned(), "ok".to_owned());
        detail.insert("address".to_owned(), address.clone());
        self.record(actor, "remote.probe", target, &detail);
        let login_methods = self.ssh.login_methods(target).await;
        Ok(ProbeResult {
            host: target.host.clone(),
            address,
            key_type,
            fingerprint,
            trusted: status == PinStatus::Same,
            login_methods,
        })
    }

    pub async fn verify(&self, request: &VerifyRequest, actor: &str) -> Result<VerifyResult, RemoteFailure> {
        let outcome = self.verify_inner(request).await;
        match &outcome {
            Ok((target, result)) => {
                let mut detail = HashMap::new();
                detail.insert("result".to_owned(), "ok".to_owned());
                detail.insert("system".to_owned(), result.system.clone());
                self.record(actor, "remote.verify", target, &detail);
            }
            Err(failure) => self.record_refusal(actor, &request.target, failure),
        }
        outcome.map(|(_, res)| res)
    }

    async fn verify_inner(
        &self,
        request: &VerifyRequest,
    ) -> Result<(RemoteTarget, VerifyResult), RemoteFailure> {
        let resolved = resolve_login(&self.remote_machines, &request.target, request.login.clone())?;
        let target = resolved.target;
        let _ = self.ssh.allowed_address(&target)?;
        self.ssh.allow_try(&target)?;
        let (line, fingerprint) = self.ssh.scan_key(&target).await?;
        if fingerprint != resolved.fingerprint {
            return Err(RemoteFailure::FingerprintMismatch);
        }
        self.ssh.trust(&line)?;
        let credentials = self.ssh.credentials(&resolved.login).await?;
        let facts = Self::read_facts(&self.ssh, &target, &credentials).await?;
        let builds: BTreeSet<String> = AgentBuilds::available(&self.config).into_keys().collect();
        let result = Self::build_result(&target.host, &fingerprint, &facts, &self.ssh.parent_url(), &builds);
        Ok((target, result))
    }

    pub async fn read_facts(
        ssh: &RemoteSsh,
        target: &RemoteTarget,
        credentials: &SshCredentials,
    ) -> Result<RemoteFacts, RemoteFailure> {
        let result = ssh
            .run(&RemoteProbe::script(), target, credentials, LOGIN_TIMEOUT, None)
            .await?;
        if result.status != 0 && SshErrors::looks_like_windows(&result.errors) {
            return Ok(RemoteProbe::windows(&target.user));
        }
        if result.status != 0 {
            return Err(RemoteFailure::from_ssh(
                &result.errors,
                result.status,
                Some(&credentials.auth),
            ));
        }
        RemoteProbe::parse(&result.output).ok_or(RemoteFailure::NoAnswer)
    }

    pub fn build_result(
        host: &str,
        fingerprint: &str,
        facts: &RemoteFacts,
        parent_url: &str,
        builds: &BTreeSet<String>,
    ) -> VerifyResult {
        let verification = RemoteVerify::run(facts, fingerprint, builds, parent_url);
        VerifyResult {
            host: host.to_owned(),
            fingerprint: fingerprint.to_owned(),
            facts: FactsView {
                os: facts.os.clone(),
                arch: facts.arch.clone(),
                version: facts.version.clone(),
                chip: facts.chip.clone(),
                user: facts.user.clone(),
                home: facts.home.clone(),
                computer_name: facts.hostname.clone(),
                cpu_cores: facts.cpu_cores,
                ram_mb: facts.ram_mb,
                disk_free_gb: facts.disk_free_gb,
            },
            requirements: verification.requirements,
            can_add: verification.can_add,
            isolation: verification.isolation,
            system: verification.system,
            security: None,
            security_fixes: Vec::new(),
        }
    }

    pub fn parent_public_key(&self) -> Result<String, RemoteFailure> {
        Ok(self.ssh.parent_key()?.public_key)
    }

    fn record(&self, actor: &str, action: &str, target: &RemoteTarget, detail: &HashMap<String, String>) {
        let named = format!("{}@{}:{}", target.user, target.host, target.port);
        let _ = self
            .audit
            .record(actor, action, Some(&named), detail, self.clock.now_secs());
    }

    fn record_refusal(&self, actor: &str, target: &RemoteLoginTarget, failure: &RemoteFailure) {
        let named = match target {
            RemoteLoginTarget::Typed { target, .. } => {
                format!("{}@{}:{}", target.user, target.host, target.port)
            }
            RemoteLoginTarget::Stored { machine } => machine.clone(),
        };
        let mut detail = HashMap::new();
        detail.insert("result".to_owned(), failure.audit_name());
        let _ = self.audit.record(
            actor,
            "remote.verify",
            Some(&named),
            &detail,
            self.clock.now_secs(),
        );
    }
}
