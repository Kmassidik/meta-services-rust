//! Fixed script text of PlanScripts: the check before an install and the removal of a box.

use super::{parent_folder, PlanScripts};
use crate::remote::install_plan::InstallPlan;
use crate::remote::remote_install_options::RemoteInstallOptions;
use crate::strict::Shell;

const LABEL: &str = "io.metaservice.agent";
const MAC_PATH: &str = "$HOME/Library/LaunchAgents/io.metaservice.agent.plist";
const LEGACY_DAEMON_PATH: &str = "/Library/LaunchDaemons/io.metaservice.agent.plist";
const LEGACY_CONTAINER_LABEL: &str = "io.metaservice.container-start";
const LEGACY_CONTAINER_PATH: &str = "/Library/LaunchDaemons/io.metaservice.container-start.plist";
const UNIT_NAME: &str = "metaservice-agent";
const LINUX_PATH: &str = "/etc/systemd/system/metaservice-agent.service";
const LINUX_USER_PATH: &str = "$HOME/.config/systemd/user/metaservice-agent.service";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovedKey {
    pub file: String,
    pub marker: String,
    pub file_created: bool,
    pub directory_created: bool,
}

/// The facts about the other computer that only the run knows, read just before anything is changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BeforeFacts {
    pub ssh_dir_existed: bool,
    pub key_file_existed: bool,
    /// The box folder is already there and is MetaService's own, from an earlier install.
    pub earlier_box_is_ours: bool,
}

impl BeforeFacts {
    pub fn new(ssh_dir_existed: bool, key_file_existed: bool) -> Self {
        BeforeFacts { ssh_dir_existed, key_file_existed, earlier_box_is_ours: false }
    }

    pub fn parse(output: &str) -> BeforeFacts {
        BeforeFacts {
            ssh_dir_existed: output.contains("ssh_dir_existed=yes"),
            key_file_existed: output.contains("key_file_existed=yes"),
            earlier_box_is_ours: output.contains("earlier_box=ours"),
        }
    }
}

/// Refuses to touch an existing folder that is not ours. Exit 20 means "already there".
pub fn before_script(options: &RemoteInstallOptions) -> String {
    let ssh = Shell::quote(&options.ssh_directory);
    let keys = Shell::quote(&format!("{}/authorized_keys", options.ssh_directory));
    let box_dir = &options.box_dir;
    let (quoted_box, manifest) = (Shell::quote(box_dir), Shell::quote(&format!("{box_dir}/manifest.json")));
    let parent = Shell::quote(&parent_folder(box_dir));
    let made_by = PlanScripts::MADE_BY;
    format!(
        "set -u\nif [ -d {ssh} ]; then echo \"ssh_dir_existed=yes\"; else echo \"ssh_dir_existed=no\"; fi\nif [ -e {keys} ]; then echo \"key_file_existed=yes\"; else echo \"key_file_existed=no\"; fi\nif [ -e {quoted_box} ]; then\n  if grep -q '\"made_by\":\"{made_by}\"' {manifest} 2>/dev/null; then echo \"earlier_box=ours\"\n  else echo \"ms-error: the folder {box_dir} already exists and is not a MetaService box, so nothing was changed\"; exit 20; fi\nfi\nif [ ! -d {parent} ]; then echo \"ms-error: the folder for the box does not exist\"; exit 21; fi\nif [ ! -w {parent} ]; then echo \"ms-error: that user cannot write there\"; exit 22; fi\necho ok\n"
    )
}

/// Takes a box away: stops the program, removes the key line it added (by its marker), then the folder.
/// With `rolling_back` it also takes a box that is only half installed (it has the marker, but no record yet).
pub fn remove_script(box_dir: &str, key: Option<&RemovedKey>, rolling_back: bool) -> String {
    let manifest = Shell::quote(&format!("{box_dir}/manifest.json"));
    let made_by = PlanScripts::MADE_BY;
    let recorded = format!("[ -f {manifest} ] && grep -q '\"made_by\":\"{made_by}\"' {manifest}");
    let partial = if rolling_back { format!(" || [ -f {} ]", Shell::quote(&format!("{box_dir}/{}", InstallPlan::PARTIAL_MARKER))) } else { String::new() };
    let stop = Shell::quote(&format!("{box_dir}/stop.sh"));
    let mut lines = vec![
        "set -u".to_string(),
        format!("if ! {{ {recorded}{partial}; }}; then echo \"ms-error: that is not a MetaService box, so nothing was removed\"; exit 30; fi"),
    ];
    lines.extend(boot_removal());
    lines.push(format!("if [ -x {stop} ]; then sh {stop}; fi"));
    lines.extend(workload_removal());
    if let Some(key) = key {
        lines.extend(key_removal(key));
    }
    lines.push(format!("rm -rf -- {}", Shell::quote(box_dir)));
    lines.push("echo removed".to_string());
    lines.join("\n") + "\n"
}

/// The containers and VMs this machine made for MetaService, removed before the box goes away.
/// Fixed text; a failure to delete one names it but does not stop the removal.
fn workload_removal() -> Vec<String> {
    [
        r#"PATH="$PATH:/usr/local/bin:/opt/homebrew/bin:/usr/sbin:/sbin""#,
        "if command -v incus >/dev/null 2>&1; then",
        "  for instance in $(incus list --format csv -c n 2>/dev/null | grep '^ms-'); do",
        r#"    incus delete --force "$instance" >/dev/null 2>&1 || echo "ms-note: could not delete $instance""#,
        "  done",
        "fi",
        "for tool in /usr/local/bin/container /opt/homebrew/bin/container container; do",
        r#"  command -v "$tool" >/dev/null 2>&1 || continue"#,
        r#"  for instance in $("$tool" list --format json 2>/dev/null | grep -o '"name":"ms-[^"]*"' | cut -d'"' -f4); do"#,
        r#"    "$tool" delete --force "$instance" >/dev/null 2>&1 || echo "ms-note: could not delete $instance""#,
        "  done",
        "  break",
        "done",
    ]
    .iter()
    .map(|line| line.to_string())
    .collect()
}

/// The boot registration, taken away with the box, before `stop.sh`. Best effort, and `sudo -n` never waits for a password.
fn boot_removal() -> Vec<String> {
    let xdg = r#"XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}""#;
    vec![
        format!("if [ -f \"{MAC_PATH}\" ]; then"),
        format!("  launchctl bootout gui/$(id -u)/{LABEL} >/dev/null 2>&1 || echo \"ms-note: could not stop {LABEL}\""),
        format!("  rm -f \"{MAC_PATH}\" >/dev/null 2>&1 || echo \"ms-note: could not remove {MAC_PATH}\""),
        "fi".to_string(),
        format!("if [ -f {LEGACY_DAEMON_PATH} ]; then"),
        format!("  sudo -n launchctl bootout system/{LABEL} >/dev/null 2>&1 || echo \"ms-note: could not stop the old system job {LABEL}\""),
        format!("  sudo -n rm -f {LEGACY_DAEMON_PATH} >/dev/null 2>&1 || echo \"ms-note: could not remove {LEGACY_DAEMON_PATH}\""),
        "fi".to_string(),
        format!("if [ -f {LEGACY_CONTAINER_PATH} ]; then"),
        format!("  sudo -n launchctl bootout system/{LEGACY_CONTAINER_LABEL} >/dev/null 2>&1 || echo \"ms-note: could not stop {LEGACY_CONTAINER_LABEL}\""),
        format!("  sudo -n rm -f {LEGACY_CONTAINER_PATH} >/dev/null 2>&1 || echo \"ms-note: could not remove {LEGACY_CONTAINER_PATH}\""),
        "fi".to_string(),
        format!("if [ -f \"{LINUX_USER_PATH}\" ]; then"),
        format!("  {xdg} systemctl --user disable --now {UNIT_NAME} >/dev/null 2>&1 || echo \"ms-note: could not stop the user unit {UNIT_NAME}\""),
        format!("  rm -f \"{LINUX_USER_PATH}\" >/dev/null 2>&1 || echo \"ms-note: could not remove {LINUX_USER_PATH}\""),
        format!("  {xdg} systemctl --user daemon-reload >/dev/null 2>&1 || true"),
        "fi".to_string(),
        format!("if [ -f {LINUX_PATH} ]; then"),
        format!("  sudo -n systemctl disable --now {UNIT_NAME} >/dev/null 2>&1 || echo \"ms-note: could not stop {UNIT_NAME}\""),
        format!("  sudo -n rm -f {LINUX_PATH} >/dev/null 2>&1 || echo \"ms-note: could not remove {LINUX_PATH}\""),
        "  sudo -n systemctl daemon-reload >/dev/null 2>&1 || true".to_string(),
        "fi".to_string(),
    ]
}

fn key_removal(key: &RemovedKey) -> Vec<String> {
    let (file, temp) = (Shell::quote(&key.file), Shell::quote(&format!("{}.ms-tmp", key.file)));
    let marker = Shell::quote(&key.marker);
    let mut lines = vec![format!("if [ -f {file} ]; then grep -vF {marker} {file} > {temp} || true; cat {temp} > {file}; rm -f {temp}; fi")];
    if key.file_created {
        lines.push(format!("if [ -f {file} ] && [ ! -s {file} ]; then rm -f {file}; fi"));
    }
    if key.directory_created {
        lines.push(format!("rmdir {} 2>/dev/null || true", Shell::quote(&parent_folder(&key.file))));
    }
    lines
}
