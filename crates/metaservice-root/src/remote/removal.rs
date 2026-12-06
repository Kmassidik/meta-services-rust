//! Removing a machine that was installed over SSH (`Root/Remote/RemoteRemoval.swift`).

use crate::remote::install_service::{InstallFailure, RemoteInstallService};
use crate::remote::ssh_process::SshResult;
use crate::remote::RemoteFailure;
use root_core::remote::host_keys::HostKeys;
use root_core::remote::plan_scripts::{PlanScripts, RemovedKey};
use root_core::remote::remote_requests::{Login, RemoteRemoveRequest};
use root_core::remote::remote_target::RemoteTarget;
use root_store::RemoteMachine;
use std::collections::HashMap;
use std::time::Duration;

const REMOVAL_TIMEOUT: Duration = Duration::from_secs(60);

pub enum RemovalError {
    Remote(RemoteFailure),
    Install(InstallFailure),
}

impl From<RemoteFailure> for RemovalError {
    fn from(value: RemoteFailure) -> Self {
        Self::Remote(value)
    }
}

impl RemoteInstallService {
    pub async fn remove(
        &self,
        machine: &str,
        request: &RemoteRemoveRequest,
        actor: &str,
    ) -> Result<(), RemovalError> {
        let record = self
            .parts
            .remote_machines
            .get(machine)
            .ok()
            .flatten()
            .ok_or(RemoteFailure::NotRemote)?;
        self.parts.tunnels.forget(machine);
        if let Some(login) = &request.login {
            self.take_away(&record, login).await?;
        }
        self.forget_local(&record).await;
        let action = if request.forget_only {
            "remote.forget"
        } else {
            "remote.remove"
        };
        let mut detail = HashMap::new();
        detail.insert("host".to_owned(), record.host.clone());
        detail.insert("box".to_owned(), record.box_dir.clone());
        let _ = self.parts.audit.record(
            actor,
            action,
            Some(machine),
            &detail,
            self.parts.clock.now_secs(),
        );
        Ok(())
    }

    async fn take_away(&self, record: &RemoteMachine, login: &Login) -> Result<(), RemovalError> {
        let target = RemoteTarget::new(&record.host, Some(record.ssh_port), &record.ssh_user)
            .map_err(|_| RemoteFailure::BadOptions("invalid stored target".to_owned()))?;
        let _ = self.parts.ssh.allowed_address(&target)?;
        self.parts.ssh.allow_try(&target)?;
        let (_, fingerprint) = self.parts.ssh.scan_key(&target).await?;
        if fingerprint != record.fingerprint {
            return Err(RemoteFailure::HostKeyChanged.into());
        }
        let credentials = self.parts.ssh.credentials(login).await?;
        let removed_key = match (&record.key_file, &record.key_marker) {
            (Some(file), Some(marker)) => Some(RemovedKey {
                file: file.clone(),
                marker: marker.clone(),
                file_created: record.key_file_created,
                directory_created: record.ssh_dir_created,
            }),
            _ => None,
        };
        let script = PlanScripts::remove_script(&record.box_dir, removed_key.as_ref(), false);
        let result = self
            .parts
            .ssh
            .run(&script, &target, &credentials, REMOVAL_TIMEOUT, None)
            .await?;
        if result.status != 0 {
            return Err(removal_failure(&result));
        }
        Ok(())
    }

    async fn forget_local(&self, record: &RemoteMachine) {
        let _ = self.parts.machines.remove(&record.machine);
        let _ = self.parts.chat_access.remove(&record.machine);
        let _ = self.parts.settings.remove(&record.machine);
        let _ = self
            .parts
            .ssh
            .pins
            .forget(&HostKeys::spec(&record.host, record.ssh_port));
        let _ = self.parts.ssh.machine_key_remove(&record.machine).await;
        let _ = self.parts.remote_machines.remove(&record.machine);
    }
}

fn removal_failure(result: &SshResult) -> RemovalError {
    if let Some(line) = result.output.lines().find(|l| l.starts_with("ms-error:")) {
        return RemovalError::Install(InstallFailure(
            line.trim_start_matches("ms-error:").trim().to_owned(),
        ));
    }
    RemovalError::Remote(RemoteFailure::from_ssh(&result.errors, result.status, None))
}
