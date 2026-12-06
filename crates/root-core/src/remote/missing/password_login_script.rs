//! Turns password login off, as ONE command run as root through sudo. This is the one fix that can lock the
//! owner out, so it is wrapped in guards: the panel offers it only when the verify script answered
//! `has_key_login=yes`, and the script itself re-checks `authorized_keys` as root before touching anything.
//! The settings go in a drop-in named `00-` so sshd reads them before macOS's own `100-macos.conf`.
//! `sshd -t` must pass and the effective config must answer `passwordauthentication no` before it reports done.
//! Remove with: sudo rm /etc/ssh/sshd_config.d/00-metaservice-login.conf

use super::install_missing_scripts::InstallMissingScripts;

pub struct PasswordLoginScript;

const HEAD: &str = r##"echo @OK@
log=$(mktemp) || { echo '@ERROR@ could not make a temporary file'; exit 1; }
trap 'rm -f "$log"' EXIT
fail() { echo "@ERROR@ $1"; tail -n 3 "$log" | sed 's/^/@DETAIL@ /'; exit 1; }
[ "$(id -u)" = 0 ] || fail 'sudo did not give administrator rights'
"##;

/// The lockout guard is duplicated: the panel checks `has_key_login` before offering, and this check runs
/// again as root at apply time. One guard alone is one stale answer away from a lockout.
const KEY_GUARD: &str = r##"keys=$(sed -e '/^[[:space:]]*#/d' "$HOME/.ssh/authorized_keys" 2>/dev/null | grep -Ec '(^|[[:space:]])(ssh-(ed25519|rsa|dss)|ecdsa-sha2-[a-z0-9-]+|sk-[a-z0-9@.-]+) [A-Za-z0-9+/=]{20,}')
[ "$keys" -ge 1 ] || fail 'no SSH key is installed for this user, so password login stays on. Add a key first (the Connect step installs it), test a key-only login, then run this again'
"##;

const MAC_STEPS: &str = r##"[ -x @TOOL@ ] || fail 'sshd was not found at @TOOL@'
mkdir -p /etc/ssh/sshd_config.d
printf '%s\n' '# Managed by MetaService. Remove with: sudo rm /etc/ssh/sshd_config.d/00-metaservice-login.conf' 'PasswordAuthentication no' 'KbdInteractiveAuthentication no' > /etc/ssh/sshd_config.d/00-metaservice-login.conf || fail 'could not write the sshd drop-in'
@TOOL@ -t || fail 'sshd rejected the new configuration, undoing'
effective="$(@TOOL@ -T 2>/dev/null | tr '[:upper:]' '[:lower:]')"
printf '%s\n' "$effective" | grep -Fxq 'passwordauthentication no' || fail 'sshd would still accept passwords (another config file wins). Nothing is changed'
"##;

/// The listening-port line stays as the original has it: when the port cannot be read, the script goes on.
const LINUX_GUARD_LINE: &str = r##"listen="$(ss -tln 2>/dev/null | awk '$4 ~ /:22$/ {print $4}' | grep -oE '[0-9]+$' | head -1)"
"##;

const LINUX_BODY: &str = r##"grep -Eq '^[[:space:]]*Include[[:space:]]+/etc/ssh/sshd_config\.d/' /etc/ssh/sshd_config || fail '/etc/ssh/sshd_config does not include sshd_config.d, so the drop-in would be ignored. Nothing is changed'
mkdir -p /etc/ssh/sshd_config.d
printf '%s\n' '# Managed by MetaService. Remove with: sudo rm /etc/ssh/sshd_config.d/00-metaservice-login.conf' 'PasswordAuthentication no' 'KbdInteractiveAuthentication no' > /etc/ssh/sshd_config.d/00-metaservice-login.conf || fail 'could not write the sshd drop-in'
sshd -t || fail 'sshd rejected the configuration, undoing'
effective="$(sshd -T 2>/dev/null | tr '[:upper:]' '[:lower:]')"
printf '%s\n' "$effective" | grep -Fxq 'passwordauthentication no' || fail 'sshd would still accept passwords (another config file wins). Nothing is changed'
if command -v systemctl >/dev/null 2>&1; then systemctl reload ssh >/dev/null 2>&1 || systemctl reload sshd >/dev/null 2>&1 || fail 'sshd did not reload'; fi
"##;

impl PasswordLoginScript {
    pub const MAC_TOOL: &'static str = "/usr/sbin/sshd";

    /// `_ssh_port` is kept for the shared signature: the port guard of the original only reads the listening port.
    pub fn script(mac: bool, _ssh_port: i64) -> String {
        let steps = if mac { MAC_STEPS.replace("@TOOL@", Self::MAC_TOOL) } else { Self::linux_steps() };
        let text = format!("{HEAD}{KEY_GUARD}{steps}echo @DONE@\n");
        InstallMissingScripts::with_markers(&text)
    }

    /// The port guard is skipped when the listening port cannot be read; `ss` may be missing on slim images.
    fn linux_steps() -> String {
        format!("{}\n{LINUX_BODY}", LINUX_GUARD_LINE.trim_end())
    }
}
