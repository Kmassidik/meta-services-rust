//! Turns the firewall on, as ONE command run as root through sudo (see `InstallMissingScripts::sudo_command`).
//! A Mac uses Apple's own firewall tool. A Linux computer uses ufw, and the SSH port the parent is
//! connected through is allowed FIRST, so turning the firewall on cannot cut this connection.

use super::install_missing_scripts::InstallMissingScripts;

pub struct FirewallScript;

const HEAD: &str = r##"echo @OK@
log=$(mktemp) || { echo '@ERROR@ could not make a temporary file'; exit 1; }
trap 'rm -f "$log"' EXIT
fail() { echo "@ERROR@ $1"; tail -n 3 "$log" | sed 's/^/@DETAIL@ /'; exit 1; }
[ "$(id -u)" = 0 ] || fail 'sudo did not give administrator rights'
"##;

const MAC_STEPS: &str = r##"[ -x @TOOL@ ] || fail 'the Mac firewall tool was not found'
@TOOL@ --setglobalstate on >"$log" 2>&1 || fail 'turning the firewall on did not work'
@TOOL@ --getglobalstate 2>/dev/null | grep -q 'State = [12]' || fail 'the firewall is still off after turning it on'
"##;

const LINUX_STEPS: &str = r##"command -v ufw >/dev/null 2>&1 || fail 'this computer has no ufw firewall, so nothing was changed. Install ufw, or use the firewall your system already has'
listen_port="$(ss -tln 2>/dev/null | awk '$4 ~ /:22$/ {print $4}' | grep -oE '[0-9]+$' | head -1)"
[ -n "$listen_port" ] || { listen_port="$(ss -tlnp 2>/dev/null | grep -i sshd | grep -oE ':[0-9]+' | tr -d ':' | head -1)"; }
[ -n "$listen_port" ] || listen_port=22
ufw allow @PORT@/tcp >"$log" 2>&1 || fail 'could not allow the SSH port first, so the firewall was not turned on'
ufw allow $listen_port/tcp >>"$log" 2>&1 || fail 'could not allow the listening SSH port, so the firewall was not turned on'
ufw --force enable >"$log" 2>&1 || fail 'turning the firewall on did not work'
ufw status 2>/dev/null | grep -qi 'Status: active' || fail 'the firewall is still off after turning it on'
ufw status 2>/dev/null | grep -q "$listen_port/tcp" || fail "the listening SSH port $listen_port is not allowed after all, undoing"
"##;

const MIN_PORT: i64 = 1;
const MAX_PORT: i64 = 65_535;

impl FirewallScript {
    pub const MAC_TOOL: &'static str = "/usr/libexec/ApplicationFirewall/socketfilterfw";

    pub fn script(mac: bool, ssh_port: i64) -> String {
        let steps = if mac { Self::mac_steps() } else { Self::linux_steps(ssh_port) };
        let text = format!("{HEAD}{steps}echo @DONE@\n");
        InstallMissingScripts::with_markers(&text)
    }

    fn mac_steps() -> String {
        MAC_STEPS.replace("@TOOL@", Self::MAC_TOOL)
    }

    /// The port is a number clamped here; it is written as a number, never as text from the other computer.
    fn linux_steps(ssh_port: i64) -> String {
        let port = ssh_port.clamp(MIN_PORT, MAX_PORT);
        LINUX_STEPS.replace("@PORT@", &port.to_string())
    }
}
