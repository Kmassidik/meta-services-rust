//! The commands that install a missing part on a Debian or Ubuntu computer. Written once here, run as
//! root through sudo as ONE command (see `sudo_command`): sudo keeps no ticket between two logins that
//! have no terminal, so a second command would ask for the password again.

use super::apple_container_script::AppleContainerScript;
use super::autostart_script::AutostartScript;
use super::firewall_script::FirewallScript;
use super::gpu_toolkit_script::GpuToolkitScript;
use super::missing_part::MissingPart;
use super::password_login_script::PasswordLoginScript;
use super::vm_packages_script::VmPackagesScript;
use crate::strict::Shell;

pub struct InstallMissingScripts;

const DEFAULT_SSH_PORT: i64 = 22;

const PRELUDE: &str = r##"export DEBIAN_FRONTEND=noninteractive NEEDRESTART_SUSPEND=1 APT_LISTCHANGES_FRONTEND=none
echo @OK@
log=$(mktemp) || { echo '@ERROR@ could not make a temporary file'; exit 1; }
trap 'rm -f "$log"' EXIT
explain() {
  if grep -qi 'could not get lock' "$log"; then echo 'another program is using the package manager (an update may be running): try again in a few minutes'
  elif grep -qi 'dpkg was interrupted' "$log"; then echo 'an earlier install was interrupted: run `sudo dpkg --configure -a` on that computer, then try again'
  elif grep -qiE 'could not resolve|temporary failure resolving|failed to fetch|unable to connect|connection (timed out|failed)' "$log"; then echo 'that computer could not reach the internet to download the package'
  else echo "$1"; fi
}
fail() { echo "@ERROR@ $(explain "$1")"; tail -n 3 "$log" | sed 's/^/@DETAIL@ /'; exit 1; }
[ "$(id -u)" = 0 ] || fail 'sudo did not give administrator rights'
aptget() {
  tries=0
  while :; do
    apt-get -y -o Dpkg::Options::=--force-confold -o DPkg::Lock::Timeout=120 "$@" >"$log" 2>&1 && return 0
    grep -qi 'could not get lock' "$log" || return 1
    tries=$((tries + 1))
    [ "$tries" -lt 12 ] || return 1
    sleep 10
  done
}
aptget update || fail 'the package list could not be updated'
"##;

const PYTHON: &str = r##"aptget install python3 || fail 'installing python3 did not work'
command -v python3 >/dev/null 2>&1 || fail 'python3 is still missing after the install'
"##;

const INCUS: &str = r##"candidate=$(apt-cache policy incus 2>/dev/null | awk '/Candidate:/ {print $2}')
case "$candidate" in ''|'(none)') fail 'this version of the system has no Incus package (Debian 13 and Ubuntu 24.04 or newer have one). Nothing was installed' ;; esac
aptget install incus || fail 'installing incus did not work'
command -v incus >/dev/null 2>&1 || fail 'incus is still missing after the install'
incus admin waitready --timeout 60 >"$log" 2>&1 || fail 'Incus was installed but did not start'
if ! incus profile device list default 2>/dev/null | grep -qx root; then
  incus admin init --minimal >"$log" 2>&1 || fail 'Incus was installed but could not be set up'
fi
getent group @GROUP@ >/dev/null 2>&1 || fail 'the @GROUP@ group is missing after the install'
usermod -a -G @GROUP@ @USER@ >"$log" 2>&1 || fail 'the user could not be added to the @GROUP@ group'
"##;

impl InstallMissingScripts {
    pub const OK_MARKER: &'static str = "ms-sudo-ok";
    pub const DONE_MARKER: &'static str = "ms-done";
    pub const ERROR_MARKER: &'static str = "ms-error:";
    pub const DETAIL_MARKER: &'static str = "ms-detail:";
    pub const INCUS_GROUP: &'static str = "incus-admin";

    /// Replaces the `@OK@`, `@DONE@`, `@ERROR@` and `@DETAIL@` placeholders of a script template.
    pub(super) fn with_markers(template: &str) -> String {
        template
            .replace("@OK@", Self::OK_MARKER)
            .replace("@DONE@", Self::DONE_MARKER)
            .replace("@ERROR@", Self::ERROR_MARKER)
            .replace("@DETAIL@", Self::DETAIL_MARKER)
    }

    /// The command line for ssh: sudo reads the password from standard input (`-S`, empty prompt), or never
    /// asks (`-n`) for a login that needs none. English messages (`LC_ALL=C`), so they can be told apart.
    pub fn sudo_command(script: &str, with_password: bool) -> String {
        let flag = if with_password { "-S" } else { "-n" };
        format!("LC_ALL=C LANGUAGE=C sudo {flag} -p '' -- sh -c {}", Shell::quote(script))
    }

    pub fn script(part: MissingPart, user: &str, box_dir: &str) -> String {
        Self::script_on(part, user, box_dir, false, DEFAULT_SSH_PORT)
    }

    pub fn script_on(part: MissingPart, user: &str, box_dir: &str, mac: bool, ssh_port: i64) -> String {
        if part == MissingPart::Firewall {
            return FirewallScript::script(mac, ssh_port);
        }
        if part == MissingPart::PasswordLogin {
            return PasswordLoginScript::script(mac, ssh_port);
        }
        if mac && part == MissingPart::VmTool {
            return AppleContainerScript::script(user, box_dir);
        }
        let Some(steps) = Self::apt_steps(part, user) else {
            return AutostartScript::script(box_dir, user);
        };
        format!("{}{steps}echo {}\n", Self::with_markers(PRELUDE), Self::DONE_MARKER)
    }

    /// The Debian and Ubuntu steps of a part the package manager installs, or None for "starts at boot".
    fn apt_steps(part: MissingPart, user: &str) -> Option<String> {
        match part {
            MissingPart::VmTool => Some(Self::incus(user)),
            MissingPart::Python => Some(PYTHON.to_string()),
            MissingPart::GpuToolkit => Some(GpuToolkitScript::body()),
            MissingPart::VmPackages => Some(VmPackagesScript::body()),
            MissingPart::Autostart | MissingPart::Firewall | MissingPart::PasswordLogin => None,
        }
    }

    fn incus(user: &str) -> String {
        INCUS.replace("@GROUP@", Self::INCUS_GROUP).replace("@USER@", &Shell::quote(user))
    }
}

#[cfg(test)]
#[path = "install_missing_scripts_tests.rs"]
mod tests;
