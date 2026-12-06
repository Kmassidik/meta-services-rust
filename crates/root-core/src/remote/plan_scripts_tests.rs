//! These tests run the generated scripts for real in a throw-away home folder, and compare every file before and after.

use super::*;
use crate::installs::MachineSettings;
use crate::remote::install_plan::{put_file, InstallPlan, PlanSource, RemoteOperation};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};

const FAKE_PROGRAM: &str = "#!/bin/sh\ncase \"$1\" in\n  enroll) printf 'enrolled %s\\n' \"$*\" > \"$(dirname \"$0\")/../state/enrolled.txt\" ;;\n  run) exec sleep 60 ;;\nesac\n";
const FAKE_KEY: &str = "ssh-ed25519 AAAAFAKEKEY somebody";
const CREATED_AT: &str = "2026-10-12T00:00:00Z";
static COUNTER: AtomicU32 = AtomicU32::new(0);

/// A throw-away home folder; stops a started program and removes itself at the end.
struct Home {
    path: String,
}

impl Home {
    fn new() -> Home {
        let path = format!("/tmp/ms-plan-{}-{}", std::process::id(), COUNTER.fetch_add(1, Ordering::SeqCst));
        std::fs::create_dir_all(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        Home { path }
    }

    fn options(&self) -> RemoteInstallOptions {
        let mut value = RemoteInstallOptions::defaults("office-mini", &self.path, "simulated", "http://127.0.0.1:9102", None);
        value.agent_port = 9333;
        value
    }

    fn file(&self, relative: &str) -> String {
        format!("{}/{relative}", self.path)
    }

    fn write(&self, relative: &str, text: &str, mode: u32) {
        let path = self.file(relative);
        std::fs::write(&path, text).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    fn mkdir(&self, relative: &str, mode: u32) {
        let path = self.file(relative);
        std::fs::create_dir(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    /// Every file, folder, its mode and content, so two states of the home folder can be compared.
    fn snapshot(&self) -> BTreeMap<String, String> {
        let mut found = BTreeMap::new();
        walk(Path::new(&self.path), Path::new(&self.path), &mut found);
        found
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        if let Ok(pid) = std::fs::read_to_string(format!("{}/metaservice-box/state/agent.pid", self.path)) {
            sh(&format!("kill {} 2>/dev/null", pid.trim()));
        }
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn walk(root: &Path, folder: &Path, found: &mut BTreeMap<String, String>) {
    for entry in std::fs::read_dir(folder).unwrap().flatten() {
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path).unwrap();
        let relative = path.strip_prefix(root).unwrap().to_string_lossy().to_string();
        let mode = meta.permissions().mode() & 0o7777;
        let content = if meta.is_dir() { "dir".to_string() } else { String::from_utf8_lossy(&std::fs::read(&path).unwrap()).to_string() };
        found.insert(relative, format!("{mode:o} {content}"));
        if meta.is_dir() {
            walk(root, &path, found);
        }
    }
}

fn sh(script: &str) -> (i32, String) {
    let mut child = Command::new("/bin/sh").arg("-s").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(script.as_bytes()).unwrap();
    let output = child.wait_for_output();
    output
}

trait WaitForOutput {
    fn wait_for_output(self) -> (i32, String);
}

impl WaitForOutput for std::process::Child {
    fn wait_for_output(self) -> (i32, String) {
        let output = self.wait_with_output().unwrap();
        let text = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        (output.status.code().unwrap_or(-1), text)
    }
}

fn put_program(options: &RemoteInstallOptions) {
    let path = format!("{}/bin/{}", options.box_dir, InstallPlan::PROGRAM_NAME);
    std::fs::write(&path, FAKE_PROGRAM).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
}

/// What the parent does: the check, then each step's script, the program streamed in as a file.
fn install(options: &RemoteInstallOptions, key: Option<&str>) -> (BeforeFacts, InstallPlan) {
    let plan = InstallPlan::make(options.clone(), None).unwrap();
    let before = sh(&PlanScripts::before_script(options));
    assert_eq!(before.0, 0, "{}", before.1);
    let facts = BeforeFacts::parse(&before.1);
    for step in &plan.steps {
        let key_line = key.map(|k| PlanScripts::key_line(k, options));
        let manifest = PlanScripts::manifest(options, CREATED_AT, &facts);
        let script = PlanScripts::script(&step.operations, Some("one-time-token"), key_line.as_deref(), Some(&manifest)).unwrap();
        let done = sh(&script);
        assert_eq!(done.0, 0, "{}: {}", step.id, done.1);
        if step.id == "folder" {
            put_program(options);
        }
    }
    (facts, plan)
}

fn keys_of(home: &Home) -> String {
    std::fs::read_to_string(home.file(".ssh/authorized_keys")).unwrap()
}

#[test]
fn the_whole_install_runs_for_real_and_only_adds_the_box_and_one_key_line() {
    let home = Home::new();
    home.mkdir(".ssh", 0o700);
    home.write(".ssh/authorized_keys", "ssh-ed25519 AAAAEXISTING me@laptop\n", 0o600);
    let untouched = home.snapshot();
    let (_, plan) = install(&home.options(), Some(FAKE_KEY));
    let after = home.snapshot();
    let added: BTreeSet<&String> = after.keys().filter(|k| !untouched.contains_key(*k)).collect();
    let expected: Vec<String> = ["metaservice-box", "metaservice-box/bin", "metaservice-box/bin/metaservice-agent", "metaservice-box/logs", "metaservice-box/logs/agent.log", "metaservice-box/manifest.json", "metaservice-box/start.sh", "metaservice-box/state", "metaservice-box/state/agent.pid", "metaservice-box/state/enrolled.txt", "metaservice-box/stop.sh"].iter().map(|s| s.to_string()).collect();
    assert_eq!(added, expected.iter().collect::<BTreeSet<_>>(), "only the box is new");
    let changed: Vec<&String> = untouched.keys().filter(|k| untouched.get(*k) != after.get(*k)).collect();
    assert_eq!(changed, [&".ssh/authorized_keys".to_string()], "the only existing file that changes is authorized_keys");
    let keys = keys_of(&home);
    assert!(keys.starts_with("ssh-ed25519 AAAAEXISTING me@laptop\n"), "the user's own line is untouched");
    assert_eq!(keys.lines().count(), 2);
    assert!(keys.ends_with("metaservice-office-mini\n"));
    assert!(!Path::new(&home.file("metaservice-box/state/enroll.token")).exists(), "the one-time token is gone");
    assert!(std::fs::read_to_string(home.file("metaservice-box/state/enrolled.txt")).unwrap().contains("--name office-mini"));
    assert_eq!(plan.options.box_dir, home.file("metaservice-box"));
}

#[test]
fn a_half_installed_box_can_be_rolled_back_but_an_unmarked_folder_cannot() {
    let home = Home::new();
    let options = home.options();
    let plan = InstallPlan::make(options.clone(), None).unwrap();
    assert_eq!(sh(&PlanScripts::before_script(&options)).0, 0);
    let folder = plan.steps.iter().find(|s| s.id == "folder").unwrap();
    assert_eq!(sh(&PlanScripts::script(&folder.operations, None, None, None).unwrap()).0, 0);
    assert!(Path::new(&format!("{}/.partial", options.box_dir)).exists());
    assert_eq!(sh(&PlanScripts::remove_script(&options.box_dir, None, false)).0, 30, "a normal removal refuses a box without its record");
    assert_eq!(sh(&PlanScripts::remove_script(&options.box_dir, None, true)).0, 0);
    assert!(home.snapshot().is_empty(), "everything the failed install made is gone");
    std::fs::create_dir(&options.box_dir).unwrap();
    assert_eq!(sh(&PlanScripts::remove_script(&options.box_dir, None, true)).0, 30, "a folder with no marker is never ours");
}

#[test]
fn removal_deletes_the_workloads_that_machine_made() {
    let home = Home::new();
    let options = home.options();
    let script = PlanScripts::remove_script(&options.box_dir, None, false);
    for part in ["incus delete --force \"$instance\"", "delete --force \"$instance\"", "grep '^ms-'", "grep -o '\"name\":\"ms-", "ms-note: could not delete"] {
        assert!(script.contains(part), "{part}");
    }
    assert!(!script.contains("incus delete --force all"), "only the names the helper made, never everything");
    assert_eq!(script, PlanScripts::remove_script(&options.box_dir, None, false), "the script is fixed text");
}

#[test]
fn removal_also_takes_the_boot_registration_away() {
    let home = Home::new();
    let script = PlanScripts::remove_script(&home.options().box_dir, None, false);
    for part in [
        "launchctl bootout gui/$(id -u)/io.metaservice.agent", "rm -f \"$HOME/Library/LaunchAgents/io.metaservice.agent.plist\"",
        "launchctl bootout system/io.metaservice.agent", "sudo -n rm -f /Library/LaunchDaemons/io.metaservice.agent.plist",
        "launchctl bootout system/io.metaservice.container-start", "sudo -n rm -f /Library/LaunchDaemons/io.metaservice.container-start.plist",
        "systemctl disable --now metaservice-agent", "sudo -n rm -f /etc/systemd/system/metaservice-agent.service", "systemctl daemon-reload",
    ] {
        assert!(script.contains(part), "{part}");
    }
    for line in script.lines().filter(|l| l.contains("gui/")) {
        assert!(!line.contains("sudo"), "the login's own job is stopped without sudo: {line}");
    }
    assert!(!script.contains("sudo -S"), "a removal never asks for a password");
    assert!(script.find("launchctl bootout").unwrap() < script.find("stop.sh").unwrap(), "the service is unregistered before the program is stopped");
}

#[test]
fn the_program_starts_from_the_box_and_stops_again() {
    let home = Home::new();
    let mut options = home.options();
    options.install_key = false;
    install(&options, None);
    let pid = std::fs::read_to_string(home.file("metaservice-box/state/agent.pid")).unwrap().trim().to_string();
    assert_eq!(sh(&format!("kill -0 {pid} && echo alive")).1.trim(), "alive");
    assert_eq!(sh(&format!("sh {}", Shell::quote(&home.file("metaservice-box/start.sh")))).1.trim(), "already running");
    sh(&format!("sh {}", Shell::quote(&home.file("metaservice-box/stop.sh"))));
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_ne!(sh(&format!("kill -0 {pid} 2>/dev/null && echo alive || echo gone")).1.trim(), "alive");
}

#[test]
fn removing_the_box_leaves_the_home_folder_exactly_as_it_was() {
    let home = Home::new();
    home.mkdir(".ssh", 0o700);
    home.write(".ssh/authorized_keys", "ssh-ed25519 AAAAEXISTING me@laptop\n\nssh-rsa AAAAOTHER other\n", 0o600);
    home.write("notes.txt", "my notes", 0o644);
    let original = home.snapshot();
    let options = home.options();
    let (facts, _) = install(&options, Some(FAKE_KEY));
    let key = RemovedKey { file: home.file(".ssh/authorized_keys"), marker: PlanScripts::key_marker("office-mini"), file_created: !facts.key_file_existed, directory_created: !facts.ssh_dir_existed };
    let removed = sh(&PlanScripts::remove_script(&options.box_dir, Some(&key), false));
    assert_eq!(removed.0, 0, "{}", removed.1);
    assert_eq!(home.snapshot(), original, "after removal the home folder is byte for byte as it was");
}

#[test]
fn when_the_ssh_folder_did_not_exist_removal_takes_what_the_install_made_away() {
    let home = Home::new();
    let original = home.snapshot();
    let options = home.options();
    let (facts, _) = install(&options, Some(FAKE_KEY));
    assert!(Path::new(&home.file(".ssh/authorized_keys")).exists());
    assert_eq!([facts.ssh_dir_existed, facts.key_file_existed], [false, false]);
    let key = RemovedKey { file: home.file(".ssh/authorized_keys"), marker: PlanScripts::key_marker("office-mini"), file_created: true, directory_created: true };
    assert_eq!(sh(&PlanScripts::remove_script(&options.box_dir, Some(&key), false)).0, 0);
    assert_eq!(home.snapshot(), original);
}

#[test]
fn an_existing_folder_is_never_touched() {
    let home = Home::new();
    home.mkdir("metaservice-box", 0o755);
    home.write("metaservice-box/mine.txt", "precious", 0o644);
    let before = home.snapshot();
    let result = sh(&PlanScripts::before_script(&home.options()));
    assert_eq!(result.0, 20);
    assert!(result.1.contains("already exists"));
    assert_eq!(home.snapshot(), before);
}

#[test]
fn removal_refuses_a_folder_that_is_not_a_metaservice_box() {
    let home = Home::new();
    home.mkdir("metaservice-box", 0o755);
    home.write("metaservice-box/mine.txt", "precious", 0o644);
    let before = home.snapshot();
    let options = home.options();
    assert_eq!(sh(&PlanScripts::remove_script(&options.box_dir, None, false)).0, 30);
    assert_eq!(home.snapshot(), before, "nothing was removed");
    home.write("metaservice-box/manifest.json", "{\"made_by\":\"someone else\"}", 0o644);
    assert_eq!(sh(&PlanScripts::remove_script(&options.box_dir, None, false)).0, 30);
}

#[test]
fn the_key_line_can_only_forward_the_agents_port() {
    let options = Home::new().options();
    let line = PlanScripts::key_line("ssh-ed25519 AAAAKEY comment-to-drop", &options);
    assert_eq!(line, "restrict,port-forwarding,permitopen=\"127.0.0.1:9333\",command=\"exit 1\" ssh-ed25519 AAAAKEY metaservice-office-mini");
    assert!(!line.contains("comment-to-drop"));
}

#[test]
fn the_key_line_also_allows_listening_for_the_way_back_to_the_parent_when_there_is_one() {
    let mut options = Home::new().options();
    options.reverse_port = Some(9102);
    let line = PlanScripts::key_line("ssh-ed25519 AAAAKEY", &options);
    assert_eq!(line, "restrict,port-forwarding,permitopen=\"127.0.0.1:9333\",permitlisten=\"127.0.0.1:9102\",command=\"exit 1\" ssh-ed25519 AAAAKEY metaservice-office-mini");
}

#[test]
fn the_manifest_is_compact_sorted_and_holds_no_secret() {
    let options = Home::new().options();
    let text = PlanScripts::manifest(&options, CREATED_AT, &BeforeFacts::new(true, false));
    assert!(text.starts_with("{\"agent_port\":9333,\"box\":"), "{text}");
    assert!(text.contains("\"made_by\":\"metaservice\""));
    assert!(text.contains("\"key_file_created\":true") && text.contains("\"ssh_dir_created\":false"));
    assert!(!text.to_lowercase().contains("token") && !text.to_lowercase().contains("password"));
    assert!(!text.contains('\n'));
}

#[test]
fn the_manifest_leaves_out_the_key_fields_without_a_key_and_does_not_escape_slashes() {
    let mut options = Home::new().options();
    options.install_key = false;
    let text = PlanScripts::manifest(&options, CREATED_AT, &BeforeFacts::new(false, false));
    assert!(!text.contains("key_file\"") && !text.contains("key_marker"), "{text}");
    assert!(text.contains("\"key_file_created\":false") && text.contains("\"ssh_dir_created\":false"));
    assert!(text.contains("\"box\":\"/tmp/ms-plan-") && text.contains("\"level\":\"folder\""));
    assert!(text.contains("\"version\":1"));
}

#[test]
fn a_script_without_what_it_needs_is_refused_and_content_cannot_end_the_heredoc() {
    let options = Home::new().options();
    let plan = InstallPlan::make(options, None).unwrap();
    let enroll = plan.steps.iter().find(|s| s.id == "enroll").unwrap();
    assert_eq!(PlanScripts::script(&enroll.operations, None, None, None), Err(PlanScriptError::Missing("the enrollment token".to_string())));
    let evil = put_file("/x/y".to_string(), "600", PlanSource::Text("a\n__METASERVICE_END__\nrm -rf /".to_string()));
    assert_eq!(PlanScripts::script(&[evil], None, None, None), Err(PlanScriptError::UnsafeContent));
    let add = RemoteOperation::AddKeyLine { file: "/x/y".to_string() };
    assert_eq!(PlanScripts::script(&[add.clone()], None, None, None), Err(PlanScriptError::Missing("the key line".to_string())));
    assert!(PlanScripts::script(&[add], None, Some("a\nb"), None).is_err());
}

#[test]
fn the_programs_own_command_lines_have_the_limits_and_stay_on_loopback() {
    let home = Home::new();
    let mut value = home.options();
    value.settings = MachineSettings { ram_reserve_mb: Some(4096), disk_reserve_gb: Some(30), ram_allowance_mb: Some(12288), disk_allowance_gb: Some(400), ..MachineSettings::default() };
    let arguments = PlanScripts::run_arguments(&value, None);
    assert_eq!(arguments[0], "run");
    let pairs = [["--bind", "127.0.0.1"], ["--chat-bind", "127.0.0.1"], ["--port", "9333"], ["--chat-port", "9432"], ["--engine", "simulated"], ["--ram-reserve-mb", "4096"], ["--disk-allowance-gb", "400"]];
    for pair in pairs {
        let index = arguments.iter().position(|a| a == pair[0]);
        assert!(index.is_some(), "{}", pair[0]);
        assert_eq!(arguments[index.unwrap() + 1], pair[1]);
    }
    assert!(PlanScripts::start_script(&value).contains("'--state-dir' 'state'"), "start.sh uses paths inside the box");
    assert!(!PlanScripts::start_script(&value).contains(&home.path), "start.sh keeps working if the folder is moved");
}

fn run_before_script(manifest: Option<&str>) -> (i32, String) {
    let home = Home::new();
    let box_path = home.file("box");
    std::fs::create_dir_all(&box_path).unwrap();
    if let Some(manifest) = manifest {
        std::fs::write(format!("{box_path}/manifest.json"), manifest).unwrap();
    }
    let mut options = home.options();
    options.box_dir = box_path;
    options.ssh_directory = home.file(".ssh");
    sh(&PlanScripts::before_script(&options))
}

#[test]
fn a_box_from_an_earlier_install_of_ours_is_reported_not_refused() {
    let result = run_before_script(Some("{\"made_by\":\"metaservice\"}"));
    assert_eq!(result.0, 0);
    assert!(BeforeFacts::parse(&result.1).earlier_box_is_ours);
}

#[test]
fn a_folder_that_is_not_ours_is_still_refused() {
    for manifest in [None, Some("{\"made_by\":\"someone else\"}")] {
        let result = run_before_script(manifest);
        assert_eq!(result.0, 20);
        assert!(result.1.contains("not a MetaService box"));
    }
}

#[test]
fn the_parent_folder_follows_nsstring_rules() {
    assert_eq!(parent_folder("/a/b/c"), "/a/b");
    assert_eq!(parent_folder("/c"), "/");
    assert_eq!(parent_folder("c"), "");
}
