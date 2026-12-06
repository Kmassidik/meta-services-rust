//! The root part of "Install it for me" for NVIDIA's container toolkit on Debian and Ubuntu: the steps of
//! NVIDIA's own install guide (package source and signing key, then the package). Docker and the like are
//! not configured: Incus needs none of that.

use super::install_missing_scripts::InstallMissingScripts;

pub struct GpuToolkitScript;

const BODY: &str = r##"aptget install --no-install-recommends ca-certificates curl gnupg2 || fail 'the tools that fetch NVIDIA'"'"'s package source could not be installed'
raw=$(mktemp) && out=$(mktemp) || fail 'could not make a temporary file'
curl -fsSL @KEY_URL@ -o "$raw" >"$log" 2>&1 || { rm -f "$raw" "$out"; fail 'NVIDIA'"'"'s signing key could not be downloaded'; }
gpg --dearmor --yes -o @KEYRING@ "$raw" >"$log" 2>&1 || { rm -f "$raw" "$out"; fail 'NVIDIA'"'"'s signing key could not be read'; }
curl -fsSL @LIST_URL@ -o "$raw" >"$log" 2>&1 || { rm -f "$raw" "$out"; fail 'NVIDIA'"'"'s package list could not be downloaded'; }
sed 's#deb https://#deb [signed-by=@KEYRING@] https://#g' "$raw" >"$out" && install -m 0644 "$out" @SOURCE_FILE@ || { rm -f "$raw" "$out"; fail 'NVIDIA'"'"'s package source could not be added'; }
rm -f "$raw" "$out"
aptget update || fail 'the package list could not be updated after adding NVIDIA'"'"'s package source'
aptget install nvidia-container-toolkit || fail 'installing nvidia-container-toolkit did not work'
command -v nvidia-ctk >/dev/null 2>&1 || fail 'the NVIDIA container toolkit is still missing after the install'
"##;

impl GpuToolkitScript {
    pub const KEY_URL: &'static str = "https://nvidia.github.io/libnvidia-container/gpgkey";
    pub const LIST_URL: &'static str = "https://nvidia.github.io/libnvidia-container/stable/deb/nvidia-container-toolkit.list";
    pub const KEYRING: &'static str = "/usr/share/keyrings/nvidia-container-toolkit-keyring.gpg";
    pub const SOURCE_FILE: &'static str = "/etc/apt/sources.list.d/nvidia-container-toolkit.list";

    pub fn body() -> String {
        InstallMissingScripts::with_markers(
            &BODY
                .replace("@KEY_URL@", Self::KEY_URL)
                .replace("@LIST_URL@", Self::LIST_URL)
                .replace("@KEYRING@", Self::KEYRING)
                .replace("@SOURCE_FILE@", Self::SOURCE_FILE),
        )
    }
}

#[cfg(test)]
#[path = "gpu_toolkit_script_tests.rs"]
mod tests;
