//! What a computer says about itself when asked over SSH, and the read-only probe script that asks. All of it is untrusted text from another
//! computer: it is cut to a short printable line, and anything unknown is ignored.

use std::collections::BTreeSet;

/// The folder the install makes next to the home folder.
pub const BOX_FOLDER_NAME: &str = "metaservice-box";
/// Where a LaunchAgent of a login lives (`AutostartScript.macPath`).
pub const AUTOSTART_MAC_PATH: &str = "$HOME/Library/LaunchAgents/io.metaservice.agent.plist";
/// Where the systemd unit lives (`AutostartScript.linuxPath`).
pub const AUTOSTART_LINUX_PATH: &str = "/etc/systemd/system/metaservice-agent.service";

const WINDOWS: &str = "Windows";
const LONGEST_VALUE: usize = 120;
const PRINTABLE_FROM: u32 = 32;
const PRINTABLE_BELOW: u32 = 127;
const KNOWN_TOOLS: [&str; 7] = ["container", "incus", "python3", "curl", "tar", "nvidia-ctk", "nvidia-container-cli"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SudoAccess {
    #[default]
    None,
    Password,
    Passwordless,
}

impl SudoAccess {
    pub fn from_raw(raw: &str) -> Option<Self> {
        match raw {
            "none" => Some(Self::None),
            "password" => Some(Self::Password),
            "passwordless" => Some(Self::Passwordless),
            _ => None,
        }
    }
}

pub use super::missing::missing_part::PackageManager;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RemoteFacts {
    pub os: String,
    pub arch: String,
    pub user: String,
    pub home: String,
    /// The name the computer calls itself (`hostname -s`).
    pub hostname: String,
    pub version: String,
    pub chip: String,
    pub cpu_cores: Option<i64>,
    pub ram_mb: Option<i64>,
    pub disk_free_gb: Option<i64>,
    pub kvm: Option<bool>,
    /// True when the CPU says it can virtualise; None when it did not say (not the same as no).
    pub virt: Option<bool>,
    /// True when a qemu program for this chip is on the PATH; None when not asked (macOS).
    pub qemu: Option<bool>,
    pub tools: BTreeSet<String>,
    pub nvidia_gpu: Option<String>,
    pub sudo: SudoAccess,
    pub package_manager: Option<PackageManager>,
    pub port_9101_free: Option<bool>,
    /// True when what listens on the port is MetaService's own program from an earlier install.
    pub port_9101_ours: bool,
    /// True when the helper is registered with the boot service; None for a computer without a box of ours.
    pub autostart: Option<bool>,
}

impl RemoteFacts {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn has_tool(&self, tool: &str) -> bool {
        self.tools.contains(tool)
    }

    /// True when the NVIDIA container toolkit is there (either of its programs).
    pub fn has_gpu_toolkit(&self) -> bool {
        self.has_tool("nvidia-ctk") || self.has_tool("nvidia-container-cli")
    }

    /// Where MetaService's folder is on that computer; empty when it did not say where its home is.
    pub fn box_path(&self) -> String {
        if self.home.is_empty() {
            return String::new();
        }
        format!("{}/{}", self.home, BOX_FOLDER_NAME)
    }

    pub fn is_mac(&self) -> bool {
        self.os == "Darwin"
    }

    pub fn is_linux(&self) -> bool {
        self.os == "Linux"
    }

    pub fn is_windows(&self) -> bool {
        self.os == WINDOWS
    }

    /// The name the parent's Agent builds go by: "darwin-arm64", "linux-x86_64", "linux-arm64".
    pub fn agent_build(&self) -> String {
        let chip = if self.arch == "arm64" || self.arch == "aarch64" { "arm64" } else { self.arch.as_str() };
        format!("{}-{}", self.os.to_lowercase(), chip)
    }
}

pub struct RemoteProbe;

impl RemoteProbe {
    /// One shell script, sent to `sh -s` on the other computer: it only reads. One login gives every fact.
    pub fn script() -> String {
        format!(
            r##"PATH="$PATH:/usr/local/bin:/usr/local/sbin:/opt/homebrew/bin:/snap/bin:/usr/sbin:/sbin"
os=$(uname -s)
echo "os=$os"
echo "arch=$(uname -m)"
echo "user=$(id -un)"
echo "host=$(hostname -s 2>/dev/null)"
echo "home=$HOME"
if [ "$os" = Darwin ]; then
  echo "version=macOS $(sw_vers -productVersion 2>/dev/null)"
  echo "chip=$(sysctl -n machdep.cpu.brand_string 2>/dev/null)"
  echo "cpu=$(sysctl -n hw.ncpu 2>/dev/null)"
  echo "ram_mb=$(( $(sysctl -n hw.memsize 2>/dev/null || echo 0) / 1048576 ))"
else
  echo "version=$(. /etc/os-release 2>/dev/null && echo "$PRETTY_NAME")"
  echo "chip=$(awk -F: '/model name/ {{print $2; exit}}' /proc/cpuinfo 2>/dev/null | sed 's/^ *//')"
  echo "cpu=$(nproc 2>/dev/null)"
  echo "ram_mb=$(awk '/MemTotal/ {{print int($2/1024)}}' /proc/meminfo 2>/dev/null)"
  if [ -e /dev/kvm ]; then echo "kvm=yes"; else echo "kvm=no"; fi
  case "$(uname -m)" in
    x86_64|amd64)
      if grep -qwE 'svm|vmx' /proc/cpuinfo 2>/dev/null; then echo "virt=yes"
      elif [ -r /proc/cpuinfo ]; then echo "virt=no"
      else echo "virt=unknown"; fi ;;
    *) echo "virt=unknown" ;;
  esac
  # A full VM needs three things, and Ubuntu 24.04 splits the last two off: what runs it (qemu-system-*), what reads its image
  # (qemu-img, in qemu-utils), and the SPICE display module (qemu-system-modules-spice). Incus uses all three, so any one
  # missing must make this "no" — otherwise the panel offers nothing and the first create fails.
  # `-spice help` exits 1 even when the module is there, so the answer is read from its output, never from its status.
  qemu=$(command -v qemu-system-x86_64 2>/dev/null || command -v qemu-system-aarch64 2>/dev/null)
  spice=no
  if [ -n "$qemu" ] && "$qemu" -spice help 2>&1 | grep -q 'spice options'; then spice=yes; fi
  if [ -n "$qemu" ] && command -v qemu-img >/dev/null 2>&1 && [ "$spice" = yes ]; then echo "qemu=yes"; else echo "qemu=no"; fi
fi
echo "disk_free_gb=$(df -Pk "$HOME" 2>/dev/null | awk 'NR==2 {{print int($4/1048576)}}')"
# Whether the helper of this computer starts again at boot. Only asked when a box of ours is there: another computer's folder is never looked at.
if [ -d "$HOME/{BOX}" ]; then
  if [ "$os" = Darwin ]; then
    if [ -f {MAC} ]; then echo "autostart=yes"; else echo "autostart=no"; fi
  elif [ -f {LINUX} ] || [ -f "$HOME/.config/systemd/user/metaservice-agent.service" ]; then
    echo "autostart=yes"
  else
    echo "autostart=no"
  fi
fi
if [ "$os" = Linux ] && command -v nvidia-smi >/dev/null 2>&1; then
  card=$(nvidia-smi -L 2>/dev/null | sed -n 's/^GPU 0: //p' | sed 's/ (UUID.*//' | head -1)
  [ -n "$card" ] && echo "nvidia_gpu=$card"
fi
for tool in container incus python3 curl tar nvidia-ctk nvidia-container-cli; do command -v "$tool" >/dev/null 2>&1 && echo "tool=$tool"; done
for manager in apt-get:apt dnf:dnf pacman:pacman zypper:zypper apk:apk; do
  if command -v "${{manager%%:*}}" >/dev/null 2>&1; then echo "pkg=${{manager##*:}}"; break; fi
done
if sudo -n true >/dev/null 2>&1; then echo "sudo=passwordless"
elif command -v sudo >/dev/null 2>&1; then echo "sudo=password"
else echo "sudo=none"; fi
if command -v lsof >/dev/null 2>&1; then
  holder=$(lsof -t -nP -iTCP:9101 -sTCP:LISTEN 2>/dev/null | head -1)
  if [ -z "$holder" ]; then echo "port_9101=free"
  elif ps -p "$holder" -o command= 2>/dev/null | grep -q metaservice-agent; then echo "port_9101=ours"
  else echo "port_9101=busy"; fi
elif command -v ss >/dev/null 2>&1; then
  if ! ss -ltn 2>/dev/null | grep -q ':9101 '; then echo "port_9101=free"
  elif ss -ltnp 2>/dev/null | grep ':9101 ' | grep -q metaservice-agent; then echo "port_9101=ours"
  else echo "port_9101=busy"; fi
fi"##,
            BOX = BOX_FOLDER_NAME,
            MAC = AUTOSTART_MAC_PATH,
            LINUX = AUTOSTART_LINUX_PATH
        )
    }

    /// A Windows computer answers the check with its own error, not with facts: all that is known about it is who logged in.
    pub fn windows(user: &str) -> RemoteFacts {
        RemoteFacts { os: WINDOWS.to_string(), user: user.to_string(), ..RemoteFacts::default() }
    }

    /// Reads the script's answer. Nothing without an OS and a chip type is useful, so that is None.
    pub fn parse(text: &str) -> Option<RemoteFacts> {
        let mut facts = RemoteFacts::default();
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else { continue };
            apply(key.trim(), &clean(value), &mut facts);
        }
        if facts.os.is_empty() || facts.arch.is_empty() {
            return None;
        }
        Some(facts)
    }
}

fn clean(value: &str) -> String {
    let printable: String = value.chars().filter(|c| (PRINTABLE_FROM..PRINTABLE_BELOW).contains(&(*c as u32))).collect();
    printable.trim().chars().take(LONGEST_VALUE).collect()
}

fn apply(key: &str, value: &str, facts: &mut RemoteFacts) {
    let text = value.to_string();
    match key {
        "os" => facts.os = text,
        "arch" => facts.arch = text,
        "user" => facts.user = text,
        "home" => facts.home = text,
        "host" => facts.hostname = text,
        "version" => facts.version = text,
        "chip" => facts.chip = text,
        "cpu" => facts.cpu_cores = value.parse().ok(),
        "ram_mb" => facts.ram_mb = value.parse().ok(),
        "disk_free_gb" => facts.disk_free_gb = value.parse().ok(),
        "nvidia_gpu" => facts.nvidia_gpu = if value.is_empty() { None } else { Some(text) },
        "kvm" => facts.kvm = flag(value),
        "virt" => facts.virt = flag(value),
        "qemu" => facts.qemu = flag(value),
        "autostart" => facts.autostart = flag(value),
        "tool" if KNOWN_TOOLS.contains(&value) => {
            facts.tools.insert(text);
        }
        "pkg" => facts.package_manager = PackageManager::from_raw(value),
        "sudo" => facts.sudo = SudoAccess::from_raw(value).unwrap_or_default(),
        "port_9101" => {
            facts.port_9101_free = Some(value == "free" || value == "ours");
            facts.port_9101_ours = value == "ours";
        }
        _ => {}
    }
}

/// A yes or no answer. Anything else is "did not find out", never a made-up no.
fn flag(value: &str) -> Option<bool> {
    match value {
        "yes" => Some(true),
        "no" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
#[path = "remote_facts_tests.rs"]
mod tests;
