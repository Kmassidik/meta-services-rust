use super::*;
use std::process::Command;

const BOX_DIR: &str = "/Users/mac/metaservice-box";
const USER: &str = "mac";
const PLIST_MARKER: &str = "__METASERVICE_PLIST__";
const UNIT_MARKER: &str = "__METASERVICE_UNIT__";

fn plist_path() -> String {
    format!("$home/{}/{}.plist", AutostartScript::AGENT_FOLDER, AutostartScript::LABEL)
}

fn script() -> String {
    AutostartScript::script(BOX_DIR, USER)
}

fn document(text: &str, opening: &str, ending: &str) -> Vec<String> {
    let lines: Vec<String> = text.split('\n').map(String::from).collect();
    let Some(start) = lines.iter().position(|line| line.contains(opening)) else {
        return Vec::new();
    };
    let Some(stop) = lines.iter().position(|line| line == ending) else {
        return Vec::new();
    };
    if stop <= start {
        return Vec::new();
    }
    lines[(start + 1)..stop].to_vec()
}

fn halves(text: &str) -> (&str, &str) {
    let idx = text.find("\nelse\n").expect("expected \\nelse\\n split");
    (&text[..idx], &text[idx + "\nelse\n".len()..])
}

#[test]
fn script_asks_system_and_writes_both_kinds() {
    let text = script();
    let expected = [
        "if [ \"$(uname -s)\" = Darwin ]; then",
        "cat > \"$plist\"",
        "launchctl bootstrap gui/$uid",
        &format!("cat > {}", AutostartScript::LINUX_PATH),
        "systemctl daemon-reload",
        &format!("systemctl enable --now {}", AutostartScript::UNIT_NAME),
        InstallMissingScripts::OK_MARKER,
        InstallMissingScripts::DONE_MARKER,
    ];
    for part in expected {
        assert!(text.contains(part), "missing: {part}");
    }
    assert!(!text.contains("aptget"), "nothing here is a package install");
    assert_eq!(script(), script(), "the script is fixed text");
}

#[test]
fn launch_agent_names_helper_of_box_with_start_script_flags() {
    let plist = AutostartScript::plist(BOX_DIR, USER).join("\n");
    assert!(plist.contains(&format!("<string>{}</string>", AutostartScript::LABEL)));
    assert!(!plist.contains("<key>UserName</key>"), "a LaunchAgent runs as the login that owns it");
    assert!(!plist.contains("<key>GroupName</key>"), "and with that login's group");
    assert!(plist.contains(&format!("<key>WorkingDirectory</key>\n  <string>{BOX_DIR}</string>")));
    assert!(plist.contains("<key>RunAtLoad</key>\n  <true/>"));
    assert!(plist.contains("<key>KeepAlive</key>\n  <true/>"));
    assert!(plist.contains(&format!(
        "<key>ThrottleInterval</key>\n  <integer>{}</integer>",
        AutostartScript::THROTTLE_SECONDS
    )));
    assert!(plist.contains(&format!("<key>StandardOutPath</key>\n  <string>{BOX_DIR}/logs/agent.log</string>")));
    assert!(plist.contains(&format!("<key>StandardErrorPath</key>\n  <string>{BOX_DIR}/logs/agent.log</string>")));
    for arg in [
        &format!("{BOX_DIR}/bin/metaservice-agent"),
        "run",
        "--state-dir",
        "state",
        "--engine",
        "apple",
        "--port",
        "9101",
        "--bind",
        "127.0.0.1",
        "--chat-port",
        "9200",
        "--chat-bind",
        "127.0.0.1",
        "--heartbeat-seconds",
        "5",
    ] {
        assert!(plist.contains(&format!("<string>{arg}</string>")), "missing arg {arg}");
    }
}

#[test]
fn launch_agent_goes_into_script_as_it_is() {
    let written = document(&script(), &format!("cat > \"$plist\" <<'{PLIST_MARKER}'"), PLIST_MARKER);
    assert_eq!(written, AutostartScript::plist(BOX_DIR, USER));
    assert_eq!(written.first().map(String::as_str), Some("<?xml version=\"1.0\" encoding=\"UTF-8\"?>"));
}

#[test]
fn launch_agent_lives_in_login_folder_and_loads_into_gui_domain() {
    let text = script();
    let (mac, _) = halves(&text);
    let expected = [
        "uid=$(id -u 'mac' 2>/dev/null)".to_string(),
        "home=$(eval echo ~mac 2>/dev/null)".to_string(),
        format!("plist=\"{}\"", plist_path()),
        format!("mkdir -p \"$home/{}\"", AutostartScript::AGENT_FOLDER),
        "chown 'mac' \"$plist\"".to_string(),
        format!("launchctl bootout gui/$uid/{}", AutostartScript::LABEL),
        "launchctl bootstrap gui/$uid \"$plist\"".to_string(),
        format!("launchctl print gui/$uid/{}", AutostartScript::LABEL),
    ];
    for part in expected {
        assert!(mac.contains(&part), "missing: {part}");
    }
    assert!(
        mac.contains(AutostartScript::AGENT_FOLDER) && mac.contains(&format!("{}.plist", AutostartScript::LABEL)),
        "the job is a LaunchAgent of the login, under its home folder"
    );
    for line in mac.lines() {
        assert!(!line.trim().starts_with("sudo"), "this half runs as root already: {line}");
    }
    for line in mac.lines().filter(|l| l.contains("/Library/LaunchDaemons")) {
        assert!(line.contains("rm -f"), "the system folder is only cleaned up, never written: {line}");
    }
}

#[test]
fn jobs_of_earlier_system_design_are_taken_away_first() {
    let text = script();
    let (mac, _) = halves(&text);
    for part in [
        format!("launchctl bootout system/{}", AutostartScript::LABEL),
        format!("rm -f {}", AutostartScript::LEGACY_DAEMON_PATH),
        format!("launchctl bootout system/{}", AutostartScript::LEGACY_CONTAINER_START_LABEL),
        format!("rm -f {}", AutostartScript::LEGACY_CONTAINER_START_PATH),
    ] {
        assert!(mac.contains(&part), "missing: {part}");
    }
    for line in mac.lines().filter(|l| l.contains("system/") && l.contains("launchctl")) {
        assert!(!line.contains("fail"), "an upgrade step never fails the install: {line}");
    }
    let stop = mac.find("cat > \"$plist\"").expect("write plist");
    let old_helper = mac.find(&format!("launchctl bootout system/{}", AutostartScript::LABEL)).expect("bootout");
    assert!(old_helper < stop, "the old job is stopped before the new file is written");
    for line in script().lines().filter(|l| l.contains("cat >")) {
        assert!(!line.contains("container-start"), "nothing writes the old container starter any more: {line}");
    }
}

#[test]
fn unit_runs_helper_of_box_and_is_enabled_for_boot() {
    let unit = AutostartScript::unit(BOX_DIR, USER);
    for part in [
        "[Unit]",
        "[Service]",
        "User=mac",
        &format!("WorkingDirectory={BOX_DIR}"),
        "Restart=always",
        "RestartSec=5",
        "[Install]",
        "WantedBy=multi-user.target",
    ] {
        assert!(unit.iter().any(|l| l == part), "missing: {part}");
    }
    let exec = format!(
        "ExecStart={BOX_DIR}/bin/metaservice-agent run --state-dir state --engine incus --port 9101 --bind 127.0.0.1 \
         --chat-port 9200 --chat-bind 127.0.0.1 --heartbeat-seconds 5"
    );
    assert!(unit.iter().any(|l| l == &exec), "missing ExecStart");
    assert_eq!(document(&script(), &format!("cat > {}", AutostartScript::LINUX_PATH), UNIT_MARKER), unit);
}

#[test]
fn linux_half_is_same_fixed_lines_as_before() {
    let text = script();
    let (_, linux) = halves(&text);
    let lines: Vec<&str> = linux.split('\n').collect();
    assert_eq!(
        lines,
        vec![
            "cat > /etc/systemd/system/metaservice-agent.service <<'__METASERVICE_UNIT__' || fail 'the unit file could not be written'",
            "[Unit]",
            "Description=MetaService helper",
            "After=network-online.target",
            "",
            "[Service]",
            "User=mac",
            "WorkingDirectory=/Users/mac/metaservice-box",
            "ExecStart=/Users/mac/metaservice-box/bin/metaservice-agent run --state-dir state --engine incus --port 9101 --bind 127.0.0.1 --chat-port 9200 --chat-bind 127.0.0.1 --heartbeat-seconds 5",
            "Restart=always",
            "RestartSec=5",
            "",
            "[Install]",
            "WantedBy=multi-user.target",
            "__METASERVICE_UNIT__",
            "chmod 644 /etc/systemd/system/metaservice-agent.service || fail 'the unit file could not be given the usual rights'",
            "chown root:root /etc/systemd/system/metaservice-agent.service || fail 'the unit file could not be given to root'",
            "systemctl daemon-reload >/dev/null 2>&1 || fail 'the unit file was written, but systemd did not reload it'",
            "systemctl enable --now metaservice-agent >/dev/null 2>&1 || fail 'the unit file was written, but systemd did not start the service'",
            "systemctl is-enabled --quiet metaservice-agent || fail 'the unit file was written, but the service is not enabled for boot'",
            "echo 'ms-detail: this computer will now start its helper by itself at boot'",
            "fi",
            "echo ms-done",
            "",
        ]
    );
}

#[test]
fn script_refuses_computer_without_box_of_ours() {
    let text = script();
    assert!(text.contains(&format!("box='{BOX_DIR}'")));
    assert!(text.contains("[ -d \"$box\" ] || fail"), "the folder is checked before anything is written");
    assert!(text.contains("there is nothing to register"));
}

#[test]
fn login_name_that_is_not_plain_user_name_is_refused() {
    let long = "a".repeat(33);
    for name in ["", "root; rm -rf /", "a b", "../etc", "mac\nUser=root", &long] {
        let text = AutostartScript::script(BOX_DIR, name);
        assert!(!text.contains("launchctl"), "{name}");
        assert!(!text.contains("systemctl"), "{name}");
        assert!(text.contains(InstallMissingScripts::ERROR_MARKER), "{name}");
    }
    assert!(AutostartScript::is_plain_login("mac"));
    assert!(AutostartScript::is_plain_login("build.user-1_x"));
}

#[test]
fn produced_documents_are_accepted_by_system_tools() {
    let status = Command::new("/bin/sh")
        .args(["-n", "-c", &script()])
        .status()
        .expect("run /bin/sh");
    assert!(status.success(), "the script is accepted by the shell before it is run");

    #[cfg(target_os = "macos")]
    {
        let path = std::env::temp_dir().join(format!("{}.plist", AutostartScript::LABEL));
        let content = AutostartScript::plist(BOX_DIR, USER).join("\n");
        std::fs::write(&path, content).expect("write plist");
        let plist_status = Command::new("/usr/bin/plutil")
            .args(["-lint", path.to_str().expect("utf8 path")])
            .status()
            .expect("run plutil");
        let _ = std::fs::remove_file(&path);
        assert!(plist_status.success(), "launchd reads a plist, not a text file");
    }
}
