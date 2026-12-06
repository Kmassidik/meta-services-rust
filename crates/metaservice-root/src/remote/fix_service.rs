//! "Install it for me": installs one missing part via `sudo -S` over SSH, wipes the
//! `SudoPassword` immediately after, and re-verifies (`Root/Remote/RemoteFixService.swift`).

use crate::config::RootConfig;
use crate::remote::agent_builds::AgentBuilds;
use crate::remote::service::{resolve_login, RemoteService, VerifyResult};
use crate::remote::ssh_process::{RemoteSsh, SshCredentials};
use crate::remote::RemoteFailure;
use ms_core::Clock;
use root_core::remote::missing::install_missing_scripts::InstallMissingScripts;
use root_core::remote::missing::install_offers::InstallOffers;
use root_core::remote::missing::missing_failure::MissingOutcome;
use root_core::remote::missing::missing_part::MissingPart;
use root_core::remote::missing::remote_fix_request::RemoteFixRequest;
use root_core::remote::missing::sudo_password::SudoPassword;
use root_core::remote::remote_facts::RemoteFacts;
use root_core::remote::remote_login_target::{RemoteLoginTarget, ResolvedLogin};
use root_core::remote::remote_target::RemoteTarget;
use root_store::{AuditStore, RemoteMachineStore};
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Duration;

const INSTALL_TIMEOUT: Duration = Duration::from_secs(900);
const SSH_FAILURE_STATUS: i32 = 255;

pub struct RemoteFixService {
    ssh: Arc<RemoteSsh>,
    config: RootConfig,
    audit: AuditStore,
    clock: Arc<dyn Clock>,
    remote_machines: RemoteMachineStore,
}

impl RemoteFixService {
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

    pub async fn fix(
        &self,
        mut request: RemoteFixRequest,
        actor: &str,
    ) -> Result<VerifyResult, RemoteFailure> {
        let target_ref = request.target.clone();
        let part = request.part;
        let outcome = self.run_fix(&mut request).await;
        request.sudo_password.wipe();
        match &outcome {
            Ok(_) => self.record(actor, &target_ref, part, "ok"),
            Err(failure) => self.record(actor, &target_ref, part, &failure.audit_name()),
        }
        outcome
    }

    async fn run_fix(&self, request: &mut RemoteFixRequest) -> Result<VerifyResult, RemoteFailure> {
        let resolved = resolve_login(&self.remote_machines, &request.target, request.login.clone())?;
        self.install(&resolved, request.part, &request.sudo_password)
            .await
    }

    async fn install(
        &self,
        resolved: &ResolvedLogin,
        part: MissingPart,
        sudo_password: &SudoPassword,
    ) -> Result<VerifyResult, RemoteFailure> {
        let target = &resolved.target;
        let _ = self.ssh.allowed_address(target)?;
        self.ssh.allow_try(target)?;
        let (line, fingerprint) = self.ssh.scan_key(target).await?;
        if fingerprint != resolved.fingerprint {
            return Err(RemoteFailure::FingerprintMismatch);
        }
        self.ssh.trust(&line)?;
        let credentials = self.ssh.credentials(&resolved.login).await?;
        let before = RemoteService::read_facts(&self.ssh, target, &credentials).await?;
        if already_there(part, &before) {
            return Ok(self.build_result(target, &fingerprint, &before));
        }
        if InstallOffers::offer(part, &before).is_none() {
            return Err(RemoteFailure::FixUnavailable);
        }
        self.run_install(part, &before, target, sudo_password, &credentials)
            .await?;
        let after = RemoteService::read_facts(&self.ssh, target, &credentials).await?;
        Ok(self.build_result(target, &fingerprint, &after))
    }

    async fn run_install(
        &self,
        part: MissingPart,
        before: &RemoteFacts,
        target: &RemoteTarget,
        sudo_password: &SudoPassword,
        credentials: &SshCredentials,
    ) -> Result<(), RemoteFailure> {
        let box_path = format!("{}/metaservice", before.home);
        let script = InstallMissingScripts::script(part, &before.user, &box_path);
        let command = InstallMissingScripts::sudo_command(&script, !sudo_password.is_empty());
        let sent = self
            .ssh
            .run_command(
                &command,
                &sudo_password.standard_input(),
                target,
                credentials,
                INSTALL_TIMEOUT,
            )
            .await?;
        if sent.status == SSH_FAILURE_STATUS {
            return Err(RemoteFailure::from_ssh(
                &sudo_password.redacted(&sent.errors),
                sent.status,
                Some(&credentials.auth),
            ));
        }
        if let Some(failure) =
            MissingOutcome::read(sent.status, &sent.output, &sent.errors, sudo_password)
        {
            return Err(RemoteFailure::Missing(failure));
        }
        Ok(())
    }

    fn build_result(
        &self,
        target: &RemoteTarget,
        fingerprint: &str,
        facts: &RemoteFacts,
    ) -> VerifyResult {
        let builds: BTreeSet<String> = AgentBuilds::available(&self.config).into_keys().collect();
        RemoteService::build_result(
            &target.host,
            fingerprint,
            facts,
            &self.ssh.parent_url(),
            &builds,
        )
    }

    fn record(&self, actor: &str, target: &RemoteLoginTarget, part: MissingPart, outcome: &str) {
        let named = match target {
            RemoteLoginTarget::Typed { target, .. } => {
                format!("{}@{}:{}", target.user, target.host, target.port)
            }
            RemoteLoginTarget::Stored { machine } => machine.clone(),
        };
        let mut detail = HashMap::new();
        detail.insert("part".to_owned(), part.raw_value().to_owned());
        detail.insert("result".to_owned(), outcome.to_owned());
        let _ = self.audit.record(
            actor,
            "remote.fix",
            Some(&named),
            &detail,
            self.clock.now_secs(),
        );
    }
}

fn already_there(part: MissingPart, facts: &RemoteFacts) -> bool {
    match part {
        MissingPart::VmTool => facts
            .tools
            .contains(if facts.is_mac() { "container" } else { "incus" }),
        MissingPart::Python => facts.tools.contains("python3"),
        MissingPart::GpuToolkit => facts.has_gpu_toolkit(),
        MissingPart::VmPackages => facts.kvm == Some(true) && facts.qemu == Some(true),
        MissingPart::Autostart => facts.autostart == Some(true),
        MissingPart::Firewall | MissingPart::PasswordLogin => false,
    }
}
