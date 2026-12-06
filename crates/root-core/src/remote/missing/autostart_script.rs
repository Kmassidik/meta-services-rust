//! The part of "Install it for me" that registers a helper which is already installed with the system's own
//! boot service: a LaunchAgent of the login on a Mac, a systemd unit on Linux. Both run
//! `<box>/bin/metaservice-agent` with the flags `start.sh` writes, as the login user, from the box.
//!
//! On a Mac it is a LaunchAgent in that login's own `gui/<uid>` domain, never a LaunchDaemon of the system:
//! Apple's container service belongs to one login (measured 2026-10-26). Do not move it back to
//! `/Library/LaunchDaemons`. The script is fixed text: only the login user and the box go into it.

use super::install_missing_scripts::InstallMissingScripts;
use crate::remote::remote_install_options::RemoteInstallOptions;
use crate::strict::Shell;

pub struct AutostartScript;

const STOP_WAIT_SECONDS: u32 = 2;
const STATE_FOLDER: &str = "state";
const LOG_FILE: &str = "logs/agent.log";
const MAC_ENGINE: &str = "apple";
const LINUX_ENGINE: &str = "incus";
const PLIST_END: &str = "__METASERVICE_PLIST__";
const UNIT_END: &str = "__METASERVICE_UNIT__";
const PROGRAM_NAME: &str = "metaservice-agent";
const HEARTBEAT_SECONDS: u32 = 5;
const LONGEST_LOGIN: usize = 32;
const PLAIN_LOGIN_EXTRA: [char; 3] = ['.', '_', '-'];

const LEGACY_REMOVAL_TEMPLATE: [&str; 4] = [
    "launchctl bootout system/@LABEL@ >/dev/null 2>&1 || true",
    "rm -f @DAEMON@ >/dev/null 2>&1 || true",
    "launchctl bootout system/@STARTER@ >/dev/null 2>&1 || true",
    "rm -f @STARTER_PATH@ >/dev/null 2>&1 || true",
];

impl AutostartScript {
    pub const LABEL: &'static str = "io.metaservice.agent";
    /// Where a LaunchAgent of a login lives, under its home folder.
    pub const AGENT_FOLDER: &'static str = "Library/LaunchAgents";
    /// The two jobs of the earlier design that ran this helper from the system domain.
    pub const LEGACY_DAEMON_PATH: &'static str = "/Library/LaunchDaemons/io.metaservice.agent.plist";
    pub const LEGACY_CONTAINER_START_LABEL: &'static str = "io.metaservice.container-start";
    pub const LEGACY_CONTAINER_START_PATH: &'static str = "/Library/LaunchDaemons/io.metaservice.container-start.plist";
    pub const UNIT_NAME: &'static str = "metaservice-agent";
    pub const LINUX_PATH: &'static str = "/etc/systemd/system/metaservice-agent.service";
    pub const THROTTLE_SECONDS: u32 = 10;
    pub const RESTART_SECONDS: u32 = 5;

    pub fn mac_path() -> String {
        format!("$HOME/{}/{}.plist", Self::AGENT_FOLDER, Self::LABEL)
    }

    /// The whole sudo script for this part: it carries its own markers and asks the computer which system it is.
    pub fn script(box_dir: &str, user: &str) -> String {
        if !Self::is_plain_login(user) {
            return Self::refusal();
        }
        let ok = InstallMissingScripts::OK_MARKER;
        let error = InstallMissingScripts::ERROR_MARKER;
        let mut lines = vec![
            format!("echo {ok}"),
            format!("[ \"$(id -u)\" = 0 ] || {{ echo '{error} sudo did not give administrator rights'; exit 1; }}"),
            format!("box={}", Shell::quote(box_dir)),
            format!("fail() {{ echo \"{error} $1\"; exit 1; }}"),
            "[ -d \"$box\" ] || fail \"there is no MetaService folder at $box on this computer, so there is nothing to register\"".to_string(),
            "if [ -x \"$box/stop.sh\" ]; then sh \"$box/stop.sh\" >/dev/null 2>&1 || true; fi".to_string(),
            format!("sleep {STOP_WAIT_SECONDS}"),
            "if [ \"$(uname -s)\" = Darwin ]; then".to_string(),
        ];
        lines.extend(Self::mac(box_dir, user));
        lines.push("else".to_string());
        lines.extend(Self::linux(box_dir, user));
        lines.push("fi".to_string());
        lines.push(format!("echo {}", InstallMissingScripts::DONE_MARKER));
        lines.push(String::new());
        lines.join("\n")
    }

    fn refusal() -> String {
        InstallMissingScripts::with_markers(
            "echo @OK@\necho '@ERROR@ this login'\"'\"'s name is not one MetaService writes a boot service for, so nothing was written'\nexit 1\n",
        )
    }

    /// The LaunchAgent of the login, and the jobs of the earlier design that must go first. The whole script
    /// is one `sudo sh -c`, so this half already runs as root, with no `sudo` of its own.
    fn mac(box_dir: &str, user: &str) -> Vec<String> {
        let (label, folder) = (Self::LABEL, Self::AGENT_FOLDER);
        let detail = InstallMissingScripts::DETAIL_MARKER;
        let mut lines = vec![
            format!("uid=$(id -u {} 2>/dev/null)", Shell::quote(user)),
            "[ -n \"$uid\" ] || fail 'this login is not known on this computer, so no boot registration was written'".to_string(),
            format!("home=$(eval echo ~{user} 2>/dev/null)"),
            "[ -n \"$home\" ] || fail 'this login has no home folder on this computer, so no boot registration was written'".to_string(),
            format!("plist=\"$home/{folder}/{label}.plist\""),
        ];
        lines.extend(Self::legacy_removal());
        lines.extend([
            format!("mkdir -p \"$home/{folder}\" || fail 'the LaunchAgents folder of this login could not be made'"),
            format!("chown {} \"$home/{folder}\" >/dev/null 2>&1 || true", Shell::quote(user)),
            format!("cat > \"$plist\" <<'{PLIST_END}' || fail 'the boot registration file could not be written'"),
        ]);
        lines.extend(Self::plist(box_dir, user));
        lines.extend([
            PLIST_END.to_string(),
            "chmod 644 \"$plist\" || fail 'the boot registration file could not be given the usual rights'".to_string(),
            format!("chown {} \"$plist\" || fail 'the boot registration file could not be given to this login'", Shell::quote(user)),
            format!("launchctl bootout gui/$uid/{label} >/dev/null 2>&1 || true"),
            "launchctl bootstrap gui/$uid \"$plist\" || fail 'the boot registration file was written, but launchd did not accept it: is that login signed in?'".to_string(),
            format!("launchctl print gui/$uid/{label} >/dev/null 2>&1 || fail 'launchd accepted the boot registration but does not list it'"),
            format!("echo '{detail} this computer will now start its helper by itself when its login is signed in'"),
        ]);
        lines
    }

    /// What the earlier design left in the system domain, removed before the LaunchAgent is loaded. Best effort.
    fn legacy_removal() -> Vec<String> {
        LEGACY_REMOVAL_TEMPLATE
            .iter()
            .map(|line| {
                line.replace("@LABEL@", Self::LABEL)
                    .replace("@DAEMON@", Self::LEGACY_DAEMON_PATH)
                    .replace("@STARTER@", Self::LEGACY_CONTAINER_START_LABEL)
                    .replace("@STARTER_PATH@", Self::LEGACY_CONTAINER_START_PATH)
            })
            .collect()
    }

    /// The LaunchAgent: the same flags `start.sh` writes, kept alive by launchd in the login's own domain.
    /// No `UserName` or `GroupName`: the job is that login's.
    pub fn plist(box_dir: &str, _user: &str) -> Vec<String> {
        let mut lines: Vec<String> = [
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>",
            "<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">",
            "<plist version=\"1.0\">",
            "<dict>",
            "  <key>Label</key>",
        ]
        .iter()
        .map(|line| line.to_string())
        .collect();
        lines.push(format!("  <string>{}</string>", Self::LABEL));
        lines.push("  <key>ProgramArguments</key>".to_string());
        lines.push("  <array>".to_string());
        lines.extend(Self::arguments(box_dir, MAC_ENGINE).iter().map(|word| format!("    <string>{}</string>", xml(word))));
        let log = xml(&format!("{box_dir}/{LOG_FILE}"));
        lines.extend([
            "  </array>".to_string(),
            "  <key>WorkingDirectory</key>".to_string(),
            format!("  <string>{}</string>", xml(box_dir)),
            "  <key>RunAtLoad</key>".to_string(),
            "  <true/>".to_string(),
            "  <key>KeepAlive</key>".to_string(),
            "  <true/>".to_string(),
            "  <key>ThrottleInterval</key>".to_string(),
            format!("  <integer>{}</integer>", Self::THROTTLE_SECONDS),
            "  <key>StandardOutPath</key>".to_string(),
            format!("  <string>{log}</string>"),
            "  <key>StandardErrorPath</key>".to_string(),
            format!("  <string>{log}</string>"),
            "</dict>".to_string(),
            "</plist>".to_string(),
        ]);
        lines
    }

    fn linux(box_dir: &str, user: &str) -> Vec<String> {
        let (path, name, detail) = (Self::LINUX_PATH, Self::UNIT_NAME, InstallMissingScripts::DETAIL_MARKER);
        let mut lines = vec![format!("cat > {path} <<'{UNIT_END}' || fail 'the unit file could not be written'")];
        lines.extend(Self::unit(box_dir, user));
        lines.extend([
            UNIT_END.to_string(),
            format!("chmod 644 {path} || fail 'the unit file could not be given the usual rights'"),
            format!("chown root:root {path} || fail 'the unit file could not be given to root'"),
            "systemctl daemon-reload >/dev/null 2>&1 || fail 'the unit file was written, but systemd did not reload it'".to_string(),
            format!("systemctl enable --now {name} >/dev/null 2>&1 || fail 'the unit file was written, but systemd did not start the service'"),
            format!("systemctl is-enabled --quiet {name} || fail 'the unit file was written, but the service is not enabled for boot'"),
            format!("echo '{detail} this computer will now start its helper by itself at boot'"),
        ]);
        lines
    }

    /// The systemd unit: the same flags `start.sh` writes, as the login user from the box, restarted whenever it stops.
    pub fn unit(box_dir: &str, user: &str) -> Vec<String> {
        vec![
            "[Unit]".to_string(),
            "Description=MetaService helper".to_string(),
            "After=network-online.target".to_string(),
            String::new(),
            "[Service]".to_string(),
            format!("User={user}"),
            format!("WorkingDirectory={box_dir}"),
            format!("ExecStart={}", Self::arguments(box_dir, LINUX_ENGINE).join(" ")),
            "Restart=always".to_string(),
            format!("RestartSec={}", Self::RESTART_SECONDS),
            String::new(),
            "[Install]".to_string(),
            "WantedBy=multi-user.target".to_string(),
        ]
    }

    /// The flags `start.sh` writes. The state folder stays relative, as there (the service starts in the box).
    pub fn arguments(box_dir: &str, engine: &str) -> Vec<String> {
        let port = RemoteInstallOptions::DEFAULT_AGENT_PORT;
        let chat_port = port + RemoteInstallOptions::CHAT_PORT_OFFSET;
        [
            format!("{box_dir}/bin/{PROGRAM_NAME}"),
            "run".to_string(),
            "--state-dir".to_string(),
            STATE_FOLDER.to_string(),
            "--engine".to_string(),
            engine.to_string(),
            "--port".to_string(),
            port.to_string(),
            "--bind".to_string(),
            "127.0.0.1".to_string(),
            "--chat-port".to_string(),
            chat_port.to_string(),
            "--chat-bind".to_string(),
            "127.0.0.1".to_string(),
            "--heartbeat-seconds".to_string(),
            HEARTBEAT_SECONDS.to_string(),
        ]
        .to_vec()
    }

    /// A login name that can go into a unit file and a plist as it is. Anything else is refused, never written.
    pub fn is_plain_login(user: &str) -> bool {
        let plain = |c: char| c.is_ascii_alphanumeric() || PLAIN_LOGIN_EXTRA.contains(&c);
        !user.is_empty() && user.chars().count() <= LONGEST_LOGIN && user.chars().all(plain)
    }
}

fn xml(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

#[cfg(test)]
#[path = "autostart_script_tests.rs"]
mod tests;
