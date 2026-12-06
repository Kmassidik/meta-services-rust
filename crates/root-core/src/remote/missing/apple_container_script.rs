//! Installs Apple's `container` tool on a Mac from Apple's signed installer package, as ONE command run as
//! root through sudo. The package is fetched from Apple's GitHub release, its signature is checked before
//! anything is installed, and it is removed afterwards. Nothing else on the Mac changes.

use super::install_missing_scripts::InstallMissingScripts;
use crate::remote::remote_facts::RemoteFacts;
use crate::remote::remote_install_options::RemoteInstallOptions;
use crate::strict::Shell;

pub struct AppleContainerScript;

const SCRIPT: &str = r##"echo @OK@
fail() { echo "@ERROR@ $1"; [ -z "$log" ] || tail -n 3 "$log" | sed 's/^/@DETAIL@ /'; exit 1; }
log=$(mktemp) || fail 'could not make a temporary file'
pkg=$(mktemp -d)/container.pkg || fail 'could not make a temporary folder'
trap 'rm -rf "$log" "$(dirname "$pkg")"' EXIT
[ "$(id -u)" = 0 ] || fail 'sudo did not give administrator rights'
curl -fsSL --max-time 600 -o "$pkg" '@URL@' >"$log" 2>&1 || fail 'that computer could not download Apple'"'"'s container installer from github.com'
pkgutil --check-signature "$pkg" >"$log" 2>&1 || fail 'the downloaded installer is not signed'
grep -q '@SIGNER@' "$log" || fail 'the downloaded installer is not signed by Apple, so it was not installed'
installer -pkg "$pkg" -target / >"$log" 2>&1 || fail 'installing Apple'"'"'s container tool did not work'
[ -x @TOOL@ ] || fail 'the container tool is still missing after the install'
@RESTART@
echo @DONE@
"##;

const ARM_CHIPS: [&str; 2] = ["arm64", "aarch64"];

impl AppleContainerScript {
    pub const VERSION: &'static str = "1.7.1";
    /// The installer must be signed by Apple (a Developer ID Installer certificate of Apple Inc.).
    pub const SIGNER: &'static str = "Developer ID Installer: Apple Inc.";
    pub const TOOL: &'static str = "/usr/local/bin/container";

    pub fn package_url() -> String {
        let v = Self::VERSION;
        format!("https://github.com/apple/container/releases/download/{v}/container-{v}-installer-signed.pkg")
    }

    /// Apple's tool needs Apple Silicon.
    pub fn supports(facts: &RemoteFacts) -> bool {
        facts.is_mac() && ARM_CHIPS.contains(&facts.arch.as_str())
    }

    /// The helper picks its engine when it starts, so one already installed in the box is restarted as that
    /// user (best effort: the tool is installed either way).
    pub fn restart_helper(user: &str, box_dir: &str) -> String {
        if user.is_empty() || !RemoteInstallOptions::is_plain_path(box_dir) {
            return ":".to_string();
        }
        let quoted = Shell::quote(user);
        let stop = Shell::quote(&format!("{box_dir}/stop.sh"));
        let start = Shell::quote(&format!("{box_dir}/start.sh"));
        format!("[ -f {start} ] && {{ sudo -u {quoted} sh {stop} >/dev/null 2>&1; sudo -u {quoted} sh {start} >/dev/null 2>&1; }}; :")
    }

    pub fn script(user: &str, box_dir: &str) -> String {
        let text = SCRIPT
            .replace("@URL@", &Self::package_url())
            .replace("@SIGNER@", Self::SIGNER)
            .replace("@TOOL@", Self::TOOL)
            .replace("@RESTART@", &Self::restart_helper(user, box_dir));
        InstallMissingScripts::with_markers(&text)
    }
}
