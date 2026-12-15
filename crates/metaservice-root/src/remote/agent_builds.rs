//! Helper binary discovery (`Root/Remote/AgentBuilds.swift`) and SSH helper replacement
//! (`HelperUpdater` + `SharedOffers` implementations for `HelperUpdateService`).

use crate::bundle_service::BoxFuture;
use crate::config::RootConfig;
use crate::helper_update::service::{HelperUpdateOffer, HelperUpdater, SharedOffers};
use crate::helper_update::HelperUpdateFailure;
use crate::http::ApiFailure;
use crate::remote::ssh_process::{is_executable, RemoteSsh};
use axum::http::StatusCode;
use root_core::remote::remote_target::RemoteTarget;
use root_core::{AgentBuild, HelperUpdateResult, HelperUpdateScript};
use root_store::RemoteMachine;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// The unrestricted parent key in remote_keys - authorized on every machine.
const PARENT_KEY_NAME: &str = "parent";

pub const AGENT_BUILD_PREFIX: &str = "metaservice-agent-";
const SEND_TIMEOUT: Duration = Duration::from_secs(300);
const UPDATE_TIMEOUT: Duration = Duration::from_secs(120);

pub struct AgentBuilds;

impl AgentBuilds {
    pub fn this_system() -> String {
        let os = match std::env::consts::OS {
            "macos" => "darwin",
            other => other,
        };
        let arch = match std::env::consts::ARCH {
            "aarch64" => "arm64",
            other => other,
        };
        format!("{os}-{arch}")
    }

    pub fn available(config: &RootConfig) -> HashMap<String, PathBuf> {
        Self::available_for(config, &Self::this_system())
    }

    pub fn available_for(config: &RootConfig, this_system: &str) -> HashMap<String, PathBuf> {
        let mut builds = HashMap::new();
        let local = PathBuf::from(&config.agent_binary);
        if is_executable(&local) {
            builds.insert(this_system.to_owned(), local);
        }
        let Some(folder) = config.agent_builds_directory.as_deref() else {
            return builds;
        };
        let Ok(entries) = fs::read_dir(folder) else {
            return builds;
        };
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else {
                continue;
            };
            let Some(system) = name.strip_prefix(AGENT_BUILD_PREFIX) else {
                continue;
            };
            let path = entry.path();
            if is_executable(&path) {
                builds.insert(system.to_owned(), path);
            }
        }
        builds
    }
}

/// Exposes discovered `AgentBuilds` as `SharedOffers` keyed by `HelperUpdateRules` system
/// (`macos-arm64`, `linux-x86_64`, `linux-arm64`).
pub struct AgentBuildOffers {
    config: RootConfig,
}

impl AgentBuildOffers {
    pub fn new(config: RootConfig) -> Self {
        Self { config }
    }
}

impl SharedOffers for AgentBuildOffers {
    fn offers(&self) -> HashMap<String, HelperUpdateOffer> {
        let mut out = HashMap::new();
        for (system, path) in AgentBuilds::available(&self.config) {
            let Some(build) = sha256_file(&path) else {
                continue;
            };
            if !AgentBuild::is_valid(&build) {
                continue;
            }
            out.insert(system, HelperUpdateOffer { build, path });
        }
        out
    }
}

fn sha256_file(path: &Path) -> Option<String> {
    let bytes = fs::read(path).ok()?;
    Some(hex::encode(Sha256::digest(&bytes)))
}

/// Replaces a remote helper binary over SSH using `HelperUpdateScript`.
pub struct SshHelperUpdater {
    ssh: Arc<RemoteSsh>,
}

impl SshHelperUpdater {
    pub fn new(ssh: Arc<RemoteSsh>) -> Self {
        Self { ssh }
    }
}

impl HelperUpdater for SshHelperUpdater {
    fn replace_over_ssh<'a>(
        &'a self,
        record: &'a RemoteMachine,
        offer: &'a HelperUpdateOffer,
    ) -> BoxFuture<'a, Result<(HelperUpdateResult, String), HelperUpdateFailure>> {
        Box::pin(async move {
            let target = RemoteTarget::new(&record.host, Some(record.ssh_port), &record.ssh_user)
                .map_err(|_| HelperUpdateFailure::LoginNeeded)?;
            // The machine key may be tunnel-restricted (command="exit 1"), which
            // blocks file transfers. The unrestricted parent key is already in
            // every machine's authorized_keys - prefer it for updates.
            let parent_key = self
                .ssh
                .keys
                .get(PARENT_KEY_NAME)
                .ok()
                .flatten()
                .ok_or(HelperUpdateFailure::LoginNeeded)?;
            let credentials = self
                .ssh
                .key_credentials(&parent_key)
                .await
                .map_err(|_| HelperUpdateFailure::LoginNeeded)?;

            let staging = format!("{}/bin/metaservice-agent.new", record.box_dir);
            let sent = self
                .ssh
                .send_file(&offer.path, &staging, &target, &credentials, SEND_TIMEOUT)
                .await
                .map_err(|e| HelperUpdateFailure::Api(e.api()))?;
            if sent.status != 0 {
                return Err(HelperUpdateFailure::Api(ApiFailure::new(
                    StatusCode::BAD_GATEWAY,
                    "update_failed",
                    "could not send the new helper binary over SSH",
                )));
            }

            let script = HelperUpdateScript::make(&record.box_dir, record.agent_port, &offer.build)
                .map_err(|_| HelperUpdateFailure::Api(ApiFailure::internal()))?;
            let ran = self
                .ssh
                .run(&script, &target, &credentials, UPDATE_TIMEOUT, None)
                .await
                .map_err(|e| HelperUpdateFailure::Api(e.api()))?;
            let code = HelperUpdateScript::code(&ran.output);
            let answer = HelperUpdateScript::outcome(&ran.output, &record.ssh_user);
            Ok((answer, code.to_owned()))
        })
    }
}
