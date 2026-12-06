//! Turns the plan's operations into text for `sh -s` on the other computer, and builds the small
//! scripts that go into the box (start, stop) and the one that takes it away. Everything that
//! comes from a name or a path goes through `Shell::quote`. The scripts stop at the first failure.

use super::install_plan::{InstallPlan, PlanSource, RemoteOperation};
use super::remote_install_options::RemoteInstallOptions;
use crate::strict::Shell;
use serde_json::{json, Map, Value};

#[path = "plan_scripts_text.rs"]
mod text;
pub use text::{BeforeFacts, RemovedKey};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanScriptError {
    Missing(String),
    UnsafeContent,
}

pub struct PlanScripts;

const HEREDOC_END: &str = "__METASERVICE_END__";
const MANIFEST_VERSION: i64 = 1;
const STATE_FOLDER_NAME: &str = "state";

/// The folder part of a path, as NSString.deletingLastPathComponent gives it.
pub(super) fn parent_folder(path: &str) -> String {
    match path.rfind('/') {
        None => String::new(),
        Some(0) => "/".to_string(),
        Some(index) => path[..index].to_string(),
    }
}

impl PlanScripts {
    pub const MADE_BY: &'static str = "metaservice";
    /// How often the helper reports to the parent.
    pub const HEARTBEAT_SECONDS: i64 = 5;

    pub fn key_marker(machine: &str) -> String {
        format!("metaservice-{machine}")
    }

    // MARK: the program's own command lines

    pub fn run_arguments(options: &RemoteInstallOptions, box_dir: Option<&str>) -> Vec<String> {
        let state = format!("{}/{STATE_FOLDER_NAME}", box_dir.unwrap_or(&options.box_dir));
        let mut arguments: Vec<String> = vec![
            "run".into(), "--state-dir".into(), state, "--engine".into(), options.engine.clone(), "--port".into(), options.agent_port.to_string(),
            "--bind".into(), "127.0.0.1".into(), "--chat-port".into(), options.chat_port().to_string(), "--chat-bind".into(), "127.0.0.1".into(),
            "--heartbeat-seconds".into(), Self::HEARTBEAT_SECONDS.to_string(),
        ];
        let settings = &options.settings;
        let limits = [
            ("--ram-reserve-mb", settings.ram_reserve_mb),
            ("--disk-reserve-gb", settings.disk_reserve_gb),
            ("--ram-allowance-mb", settings.ram_allowance_mb),
            ("--disk-allowance-gb", settings.disk_allowance_gb),
        ];
        for (flag, value) in limits {
            if let Some(value) = value {
                arguments.push(flag.to_string());
                arguments.push(value.to_string());
            }
        }
        arguments
    }

    pub fn enroll_command(options: &RemoteInstallOptions, box_dir: Option<&str>) -> String {
        let box_dir = box_dir.unwrap_or(&options.box_dir);
        let words = [
            format!("{box_dir}/bin/{}", InstallPlan::PROGRAM_NAME), "enroll".into(), "--root".into(), options.root_url.clone(), "--name".into(), options.name.clone(),
            "--enrollment-token-file".into(), format!("{box_dir}/state/enroll.token"), "--state-dir".into(), format!("{box_dir}/state"),
        ];
        words.iter().map(|word| Shell::quote(word)).collect::<Vec<_>>().join(" ")
    }

    // MARK: what goes into the box

    pub fn start_script(options: &RemoteInstallOptions) -> String {
        let arguments = Self::run_arguments(options, None).iter().map(|a| Shell::quote(&relative(a, &options.box_dir))).collect::<Vec<_>>().join(" ");
        let program = InstallPlan::PROGRAM_NAME;
        format!(
            "#!/bin/sh\n# Starts the MetaService program of this box. Made by the parent. To take MetaService away, remove the machine in the dashboard (or delete this whole folder).\ncd \"$(dirname \"$0\")\" || exit 1\nif [ -f state/agent.pid ] && kill -0 \"$(cat state/agent.pid)\" 2>/dev/null; then echo \"already running\"; exit 0; fi\nnohup ./bin/{program} {arguments} >> logs/agent.log 2>&1 &\necho $! > state/agent.pid\necho \"started\"\n"
        )
    }

    pub fn stop_script() -> String {
        "#!/bin/sh\ncd \"$(dirname \"$0\")\" || exit 1\nif [ -f state/agent.pid ]; then kill \"$(cat state/agent.pid)\" 2>/dev/null; rm -f state/agent.pid; fi\n".to_string()
    }

    /// The record of what the install added. Compact, with sorted keys, so it is the same every time.
    pub fn manifest(options: &RemoteInstallOptions, created_at: &str, before: &BeforeFacts) -> String {
        let box_dir = &options.box_dir;
        let program = InstallPlan::PROGRAM_NAME;
        let paths: Vec<String> = [
            box_dir.clone(), format!("{box_dir}/bin"), format!("{box_dir}/state"), format!("{box_dir}/logs"), format!("{box_dir}/bin/{program}"),
            format!("{box_dir}/start.sh"), format!("{box_dir}/stop.sh"), format!("{box_dir}/manifest.json"),
        ]
        .into();
        let mut record = Map::new();
        record.insert("made_by".into(), json!(Self::MADE_BY));
        record.insert("version".into(), json!(MANIFEST_VERSION));
        record.insert("machine".into(), json!(options.name));
        record.insert("created_at".into(), json!(created_at));
        record.insert("level".into(), json!(options.level.raw_value()));
        record.insert("box".into(), json!(box_dir));
        record.insert("agent_port".into(), json!(options.agent_port));
        record.insert("engine".into(), json!(options.engine));
        record.insert("created_paths".into(), json!(paths));
        if options.install_key {
            record.insert("key_file".into(), json!(format!("{}/authorized_keys", options.ssh_directory)));
            record.insert("key_marker".into(), json!(Self::key_marker(&options.name)));
        }
        record.insert("key_file_created".into(), json!(options.install_key && !before.key_file_existed));
        record.insert("ssh_dir_created".into(), json!(options.install_key && !before.ssh_dir_existed));
        // serde_json's Map keeps keys sorted (no preserve_order), and to_string is compact.
        Value::Object(record).to_string()
    }

    /// The restricted authorized_keys line: it can only forward the Agent's port on that computer.
    pub fn key_line(public_key: &str, options: &RemoteInstallOptions) -> String {
        let key = public_key.split(' ').filter(|part| !part.is_empty()).take(2).collect::<Vec<_>>().join(" ");
        let listen = options.reverse_port.map(|port| format!(",permitlisten=\"127.0.0.1:{port}\"")).unwrap_or_default();
        let (port, marker) = (options.agent_port, Self::key_marker(&options.name));
        format!("restrict,port-forwarding,permitopen=\"127.0.0.1:{port}\"{listen},command=\"exit 1\" {key} {marker}")
    }

    // MARK: operations to script

    /// The text for `sh -s`. The program itself (`AgentBinary`) is streamed by another command, so it is skipped here.
    pub fn script(operations: &[RemoteOperation], enroll_token: Option<&str>, key_line: Option<&str>, manifest: Option<&str>) -> Result<String, PlanScriptError> {
        let mut lines = vec!["set -eu".to_string(), "umask 077".to_string()];
        for operation in operations {
            lines.extend(commands_for(operation, enroll_token, key_line, manifest)?);
        }
        Ok(lines.join("\n") + "\n")
    }

    pub fn before_script(options: &RemoteInstallOptions) -> String {
        text::before_script(options)
    }

    pub fn remove_script(box_dir: &str, key: Option<&RemovedKey>, rolling_back: bool) -> String {
        text::remove_script(box_dir, key, rolling_back)
    }
}

/// A path inside the box written relative to it, so start.sh keeps working if the folder is moved.
fn relative(argument: &str, box_dir: &str) -> String {
    match argument.strip_prefix(&format!("{box_dir}/")) {
        Some(rest) => rest.to_string(),
        None => argument.to_string(),
    }
}

fn commands_for(operation: &RemoteOperation, enroll_token: Option<&str>, key_line: Option<&str>, manifest: Option<&str>) -> Result<Vec<String>, PlanScriptError> {
    let missing = |what: &str| PlanScriptError::Missing(what.to_string());
    match operation {
        RemoteOperation::MakeFolder { path, mode } => Ok(vec![format!("mkdir -m {mode} -- {}", Shell::quote(path))]),
        RemoteOperation::PutFile { source: PlanSource::AgentBinary, .. } => Ok(vec![]),
        RemoteOperation::PutFile { path, mode, source: PlanSource::Text(content) } => file_commands(path, mode, content),
        RemoteOperation::PutFile { path, mode, source: PlanSource::EnrollToken } => file_commands(path, mode, enroll_token.ok_or_else(|| missing("the enrollment token"))?),
        RemoteOperation::PutFile { path, mode, source: PlanSource::Manifest } => file_commands(path, mode, manifest.ok_or_else(|| missing("the manifest"))?),
        RemoteOperation::Run { command } | RemoteOperation::RunAsAdmin { command } => Ok(vec![command.clone()]),
        RemoteOperation::AddKeyLine { file } => key_commands(file, key_line.ok_or_else(|| missing("the key line"))?),
    }
}

fn file_commands(path: &str, mode: &str, content: &str) -> Result<Vec<String>, PlanScriptError> {
    if content.contains(HEREDOC_END) {
        return Err(PlanScriptError::UnsafeContent);
    }
    let quoted = Shell::quote(path);
    let body = content.strip_suffix('\n').unwrap_or(content);
    Ok(vec![format!("cat > {quoted} <<'{HEREDOC_END}'"), body.to_string(), HEREDOC_END.to_string(), format!("chmod {mode} {quoted}")])
}

/// Adds the line at the end of the file, after a newline if the file does not end in one.
/// Idempotent: replaces any previous line carrying this machine's marker, then appends the current one.
fn key_commands(path: &str, line: &str) -> Result<Vec<String>, PlanScriptError> {
    if line.contains('\n') || line.contains(HEREDOC_END) {
        return Err(PlanScriptError::UnsafeContent);
    }
    let (folder, file) = (Shell::quote(&parent_folder(path)), Shell::quote(path));
    let temp = Shell::quote(&format!("{path}.ms-tmp"));
    // The marker is the key line's last field (see key_line: "... <key> metaservice-<name>").
    let marker = Shell::quote(line.split(' ').filter(|part| !part.is_empty()).last().unwrap_or(""));
    Ok(vec![
        format!("[ -d {folder} ] || mkdir -m 700 -- {folder}"),
        format!("[ -e {file} ] || {{ : > {file}; chmod 600 {file}; }}"),
        format!("if [ -f {file} ]; then grep -vF {marker} {file} > {temp} || true; cat {temp} > {file}; rm -f {temp}; fi"),
        format!("if [ -s {file} ] && [ \"$(tail -c 1 {file} | wc -l)\" -eq 0 ]; then echo >> {file}; fi"),
        format!("printf '%s\\n' {} >> {file}", Shell::quote(line)),
    ])
}

#[cfg(test)]
#[path = "plan_scripts_tests.rs"]
mod tests;
