//! The install of one machine, as the operator sees it and the parent carries it out.
//! Level "folder": everything goes into one folder the install makes, plus (only if allowed)
//! one restricted line in the user's authorized_keys. Nothing that exists is modified.

use super::plan_scripts::PlanScripts;
use super::remote_install_options::{RemoteInstallError, RemoteInstallOptions};
use crate::strict::Shell;

/// Where the content of a file comes from when the plan is carried out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanSource {
    Text(String),
    /// The one-time enrollment token, known only when the plan runs.
    EnrollToken,
    /// The MetaService program for that system, streamed as it is.
    AgentBinary,
    /// The record of what the install added, written last.
    Manifest,
}

/// One small thing done on the other computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteOperation {
    MakeFolder { path: String, mode: String },
    PutFile { path: String, mode: String, source: PlanSource },
    Run { command: String },
    /// Adds one marked, restricted line for the parent's key to an authorized_keys file.
    AddKeyLine { file: String },
    RunAsAdmin { command: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedStep {
    pub id: String,
    pub label: String,
    /// What this step changes on that computer, in plain words.
    pub changes: Vec<String>,
    pub operations: Vec<RemoteOperation>,
}

impl PlannedStep {
    pub fn new(id: &str, label: &str, changes: Vec<String>, operations: Vec<RemoteOperation>) -> Self {
        PlannedStep { id: id.to_string(), label: label.to_string(), changes, operations }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct InstallPlan {
    pub options: RemoteInstallOptions,
    pub steps: Vec<PlannedStep>,
}

const BYTES_PER_MB: u64 = 1_048_576;
const FOLDER_MODE: &str = "700";
const PRIVATE_FILE_MODE: &str = "600";
const PARTIAL_TEXT: &str = "being installed\n";

pub fn make_folder(path: String, mode: &str) -> RemoteOperation {
    RemoteOperation::MakeFolder { path, mode: mode.to_string() }
}

pub fn put_file(path: String, mode: &str, source: PlanSource) -> RemoteOperation {
    RemoteOperation::PutFile { path, mode: mode.to_string(), source }
}

pub fn run(command: String) -> RemoteOperation {
    RemoteOperation::Run { command }
}

/// "Copy the MetaService program (N MB) to <box>/bin, and check it arrived whole."
pub fn copy_agent_sentence(box_dir: &str, size: Option<u64>) -> String {
    match size {
        Some(bytes) => format!("Copy the MetaService program ({} MB) to {box_dir}/bin, and check it arrived whole.", bytes / BYTES_PER_MB),
        None => format!("Copy the MetaService program to {box_dir}/bin, and check it arrived whole."),
    }
}

impl InstallPlan {
    pub const PROGRAM_NAME: &'static str = "metaservice-agent";
    /// Lives in the box while the install is under way and is deleted when the record is written.
    pub const PARTIAL_MARKER: &'static str = ".partial";

    pub fn make(options: RemoteInstallOptions, agent_size: Option<u64>) -> Result<InstallPlan, RemoteInstallError> {
        let options = options.validated()?;
        let box_dir = options.box_dir.clone();
        let mut steps = vec![Self::folder(&box_dir), Self::agent(&box_dir, agent_size), Self::enroll(&options), Self::start(&options)];
        if options.install_key {
            steps.push(Self::key(&options));
        }
        steps.push(Self::manifest(&options));
        Ok(InstallPlan { options, steps })
    }

    /// Every path the install creates, which is what removal deletes and what the manifest lists.
    pub fn created_paths(&self) -> Vec<String> {
        let operations = self.steps.iter().flat_map(|step| step.operations.iter());
        operations
            .filter_map(|operation| match operation {
                RemoteOperation::MakeFolder { path, .. } => Some(path.clone()),
                RemoteOperation::PutFile { path, .. } => Some(path.clone()),
                _ => None,
            })
            .collect()
    }

    fn folder(box_dir: &str) -> PlannedStep {
        let folders = [box_dir.to_string(), format!("{box_dir}/bin"), format!("{box_dir}/state"), format!("{box_dir}/logs")];
        let mut operations: Vec<RemoteOperation> = folders.into_iter().map(|path| make_folder(path, FOLDER_MODE)).collect();
        operations.push(put_file(format!("{box_dir}/{}", Self::PARTIAL_MARKER), PRIVATE_FILE_MODE, PlanSource::Text(PARTIAL_TEXT.to_string())));
        let changes = vec![format!("Create the folder {box_dir} (with bin, state and logs inside). It is new: nothing in it exists yet.")];
        PlannedStep::new("folder", "Make the box folder", changes, operations)
    }

    fn agent(box_dir: &str, size: Option<u64>) -> PlannedStep {
        let path = format!("{box_dir}/bin/{}", Self::PROGRAM_NAME);
        PlannedStep::new("agent", "Copy the MetaService program", vec![copy_agent_sentence(box_dir, size)], vec![put_file(path, FOLDER_MODE, PlanSource::AgentBinary)])
    }

    fn enroll(options: &RemoteInstallOptions) -> PlannedStep {
        let token = format!("{}/state/enroll.token", options.box_dir);
        let mut changes = vec![format!("Introduce it to the parent at {} with a one-time token that is used once and then deleted.", options.root_url)];
        if options.reverse_port.is_some() {
            changes.push("The way to the parent goes back through the SSH connection itself, so the parent does not listen on your network.".to_string());
        }
        let operations = vec![
            put_file(token.clone(), PRIVATE_FILE_MODE, PlanSource::EnrollToken),
            run(PlanScripts::enroll_command(options, None)),
            run(format!("rm -f -- {}", Shell::quote(&token))),
        ];
        PlannedStep::new("enroll", "Enroll it with the parent", changes, operations)
    }

    fn start(options: &RemoteInstallOptions) -> PlannedStep {
        let box_dir = &options.box_dir;
        let changes = vec![
            format!("Write {box_dir}/start.sh and {box_dir}/stop.sh, then start the program. It listens only on 127.0.0.1:{} of that computer, so nothing else on the network can reach it.", options.agent_port),
            format!("Once it answers, it is also set to start again by itself after a restart (a systemd user unit on Linux, a LaunchAgent on a Mac, both in that login's home, no admin rights). If that cannot be done, run {box_dir}/start.sh after a restart."),
        ];
        let operations = vec![
            put_file(format!("{box_dir}/start.sh"), FOLDER_MODE, PlanSource::Text(PlanScripts::start_script(options))),
            put_file(format!("{box_dir}/stop.sh"), FOLDER_MODE, PlanSource::Text(PlanScripts::stop_script())),
            run(format!("sh {}", Shell::quote(&format!("{box_dir}/start.sh")))),
        ];
        PlannedStep::new("start", "Start the program", changes, operations)
    }

    fn key(options: &RemoteInstallOptions) -> PlannedStep {
        let file = format!("{}/authorized_keys", options.ssh_directory);
        let way_back = options.reverse_port.map(|port| format!(" and the way back to the parent (port {port})")).unwrap_or_default();
        let changes = vec![
            format!("Add ONE line to {file} for a key made for this machine. The line is marked {} and is restricted: it can only forward the Agent's port {}{way_back}, no shell, nothing else.", PlanScripts::key_marker(&options.name), options.agent_port),
            "This is the only change to a file that already exists. Removing the machine removes the line again.".to_string(),
        ];
        PlannedStep::new("key", "Allow the parent's tunnel", changes, vec![RemoteOperation::AddKeyLine { file }])
    }

    fn manifest(options: &RemoteInstallOptions) -> PlannedStep {
        let box_dir = &options.box_dir;
        let marker = Shell::quote(&format!("{box_dir}/{}", Self::PARTIAL_MARKER));
        let changes = vec![format!("Write {box_dir}/manifest.json: a list of everything this install added, so it can be removed exactly.")];
        let operations = vec![put_file(format!("{box_dir}/manifest.json"), PRIVATE_FILE_MODE, PlanSource::Manifest), run(format!("rm -f -- {marker}"))];
        PlannedStep::new("manifest", "Write the record", changes, operations)
    }
}

#[cfg(test)]
#[path = "install_plan_tests.rs"]
mod tests;
