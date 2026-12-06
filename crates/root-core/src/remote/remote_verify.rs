//! What "Connect" shows before anything is installed: the list of what the other computer has, and what the install could do there.
//! Turns what a computer said about itself into the ✓ ✗ list: a computer can be added only when every row is ✓, and every ✗ says what to do. Read-only.

use std::collections::BTreeSet;

use serde::Serialize;

use super::autostart::Autostart;
use super::missing::install_offers::InstallOffers;
use super::missing::manual_fixes::ManualFixes;
use super::missing::missing_part::MissingPart;
use super::remote_facts::{RemoteFacts, SudoAccess};
use super::vm_support::VmSupport;
use crate::installs::{ComputerChecks, Requirement};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RemoteVerification {
    pub requirements: Vec<Requirement>,
    #[serde(rename = "canAdd")]
    pub can_add: bool,
    /// The isolation levels possible there: "folder" always, "dedicated_user" when the login can use sudo.
    pub isolation: Vec<String>,
    pub system: String,
}

pub struct RemoteVerify;

impl RemoteVerify {
    pub const MINIMUM_RAM_MB: i64 = 4096;
    pub const AGENT_PORT: i64 = 9101;
    pub const GPU_TOOLKIT_ROW: &'static str = "gpu_toolkit";
    /// The tool that makes VMs (Apple container, Incus) is only needed to create VMs: the computer can be added and monitored without it.
    pub const VM_TOOL_ROW: &'static str = "vm_tool";
    /// Rows whose cross does not stop the computer from being added: the computer works without them, only one feature does not.
    pub const OPTIONAL_ROWS: [&'static str; 3] = [Self::GPU_TOOLKIT_ROW, Autostart::ROW_ID, Self::VM_TOOL_ROW];
    const MEGABYTES_PER_GB: i64 = 1024;
    const SUPPORTED_ARCHES: [&'static str; 3] = ["arm64", "aarch64", "x86_64"];
    const APPLE_ARCHES: [&'static str; 2] = ["arm64", "aarch64"];
    const FOLDER_ISOLATION: &'static str = "folder";
    const DEDICATED_ISOLATION: &'static str = "dedicated_user";
    const USE_A_SUPPORTED: &'static str = "Use a Mac or a Linux computer (x86_64 or ARM).";

    /// `parent_url` is where an Agent there will find the parent: its own loopback, through the SSH connection (see ParentUrl).
    pub fn run(facts: &RemoteFacts, fingerprint: &str, agent_builds: &BTreeSet<String>, parent_url: &str) -> RemoteVerification {
        if facts.is_windows() {
            return Self::windows(facts, fingerprint);
        }
        let mut rows = vec![
            Self::login(facts, fingerprint),
            Self::system(facts),
            Self::agent(facts, agent_builds),
            Self::memory(facts),
            Self::disk(facts),
            Self::vm_support(facts),
            Self::vm_tool(facts),
        ];
        rows.extend(Self::gpu_toolkit(facts));
        rows.extend([Self::python(facts), Self::admin(facts), Self::port(facts), Self::parent(parent_url)]);
        rows.extend(Autostart::requirement(facts));
        let can_add = rows.iter().filter(|r| !Self::OPTIONAL_ROWS.contains(&r.id.as_str())).all(|r| r.ok);
        let isolation = if facts.sudo == SudoAccess::None {
            vec![Self::FOLDER_ISOLATION.to_string()]
        } else {
            vec![Self::FOLDER_ISOLATION.to_string(), Self::DEDICATED_ISOLATION.to_string()]
        };
        RemoteVerification { requirements: rows, can_add, isolation, system: Self::named(facts) }
    }

    fn named(facts: &RemoteFacts) -> String {
        [facts.version.as_str(), facts.chip.as_str(), facts.arch.as_str()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")
    }

    /// Windows has no helper program and the check itself is a shell script, so there is nothing more to ask: one cross that says why.
    fn windows(facts: &RemoteFacts, fingerprint: &str) -> RemoteVerification {
        let system = Requirement::new(
            "system",
            "System",
            false,
            "Windows is not supported yet. MetaService's check and its helper program are made for macOS and Linux; there is no Windows helper.",
            Some(Self::USE_A_SUPPORTED.to_string()),
            None,
        );
        RemoteVerification { requirements: vec![Self::login(facts, fingerprint), system], can_add: false, isolation: vec![], system: facts.os.clone() }
    }

    pub fn parent(url: &str) -> Requirement {
        let detail = format!("The Agent will report to {url} there, which leads back through this SSH connection.");
        Requirement::new("parent", "The parent can be reached from there", true, detail, None, None)
    }

    pub fn login(facts: &RemoteFacts, fingerprint: &str) -> Requirement {
        Requirement::new("login", "Login", true, format!("Logged in as {}. Host key {fingerprint}.", facts.user), None, None)
    }

    pub fn system(facts: &RemoteFacts) -> Requirement {
        let known = (facts.is_mac() || facts.is_linux()) && Self::SUPPORTED_ARCHES.contains(&facts.arch.as_str());
        let detail = if known {
            Self::named(facts)
        } else {
            format!("{} on {} is not supported. MetaService runs on macOS and Linux (x86_64 or ARM).", facts.os, facts.arch)
        };
        Requirement::new("system", "System", known, detail, Some(Self::USE_A_SUPPORTED.to_string()), None)
    }

    pub fn agent(facts: &RemoteFacts, builds: &BTreeSet<String>) -> Requirement {
        let build = facts.agent_build();
        let have = builds.contains(&build);
        let detail = if have {
            format!("Found ({build}).")
        } else {
            format!("The parent has no MetaService program for {build} yet, so it cannot be installed there.")
        };
        Requirement::new("agent", "MetaService program for this system", have, detail, Some(Self::missing_program_fix(facts)), None)
    }

    /// Linux programs come from one script on the parent's computer; a Mac program is built there by hand.
    fn missing_program_fix(facts: &RemoteFacts) -> String {
        if !facts.is_linux() {
            return format!("Build the {} program on the parent's side and put it in the parent's state/agent-builds folder, then check again.", facts.agent_build());
        }
        "Run scripts/build-linux-helpers.sh on the parent's computer, then check again.".to_string()
    }

    pub fn memory(facts: &RemoteFacts) -> Requirement {
        let ram = facts.ram_mb.unwrap_or(0);
        let enough = ram >= Self::MINIMUM_RAM_MB;
        let min_gb = Self::MINIMUM_RAM_MB / Self::MEGABYTES_PER_GB;
        let (detail, fix) = match (facts.ram_mb, enough) {
            (None, _) => (
                "Could not read it.".to_string(),
                format!("Check again. If it keeps failing, run `{}` on that computer to see why.", if facts.is_mac() { "sysctl hw.memsize" } else { "free -m" }),
            ),
            (Some(_), true) => (format!("{} GB.", ram / Self::MEGABYTES_PER_GB), String::new()),
            (Some(_), false) => (format!("{ram} MB; VMs need at least {min_gb} GB."), format!("Use a computer with at least {min_gb} GB of memory.")),
        };
        Requirement::new("memory", "Memory", enough, detail, Some(fix), None)
    }

    pub fn disk(facts: &RemoteFacts) -> Requirement {
        let free = facts.disk_free_gb.unwrap_or(0);
        let minimum = ComputerChecks::MINIMUM_FREE_DISK_GB;
        let enough = free >= minimum;
        let (detail, fix) = match (facts.disk_free_gb, enough) {
            (None, _) => ("Could not read it.".to_string(), "Check again. If it keeps failing, run `df -h ~` on that computer to see why.".to_string()),
            (Some(_), true) => (format!("{free} GB free."), String::new()),
            (Some(_), false) => (
                format!("{free} GB free; VMs need at least {minimum} GB."),
                format!("Free up space on that computer until at least {minimum} GB is free."),
            ),
        };
        Requirement::new("disk", "Free disk space", enough, detail, Some(fix), None)
    }

    pub fn vm_support(facts: &RemoteFacts) -> Requirement {
        if !facts.is_mac() {
            return VmSupport::requirement(facts);
        }
        let apple = Self::APPLE_ARCHES.contains(&facts.arch.as_str());
        let detail = if apple { "Apple Silicon can." } else { "Apple's container tool needs Apple Silicon." };
        Requirement::new("vm_support", "Can run VMs", apple, detail, Some("Use a Mac with Apple Silicon (M1 or newer).".to_string()), None)
    }

    pub fn vm_tool(facts: &RemoteFacts) -> Requirement {
        let (tool, label) = if facts.is_mac() { ("container", "Apple's container tool (makes the VMs)") } else { ("incus", "Incus (makes the VMs)") };
        let found = facts.has_tool(tool);
        let detail = if found {
            "Installed. It is used as it is; nothing about it is changed."
        } else {
            "Not installed. It is only needed to make VMs: you can add the computer now and install it later."
        };
        Requirement::new(Self::VM_TOOL_ROW, label, found, detail, Some(ManualFixes::vm_tool(facts)), InstallOffers::offer(MissingPart::VmTool, facts))
    }

    /// Only for a Linux computer with an NVIDIA card: without NVIDIA's container toolkit a container cannot use the card. Not needed to add the computer.
    pub fn gpu_toolkit(facts: &RemoteFacts) -> Vec<Requirement> {
        let Some(card) = facts.nvidia_gpu.as_ref().filter(|_| facts.is_linux()) else { return vec![] };
        let found = facts.has_gpu_toolkit();
        let detail = if found {
            format!("Installed. Containers can share the {card}.")
        } else {
            format!("Not installed. This computer has an NVIDIA GPU ({card}) but containers cannot use it yet. You can add the computer without it.")
        };
        vec![Requirement::new(
            Self::GPU_TOOLKIT_ROW,
            "NVIDIA container toolkit (lets containers use the GPU)",
            found,
            detail,
            Some(ManualFixes::gpu_toolkit(facts)),
            InstallOffers::offer(MissingPart::GpuToolkit, facts),
        )]
    }

    pub fn python(facts: &RemoteFacts) -> Requirement {
        let found = facts.has_tool("python3");
        let detail = if found { "Found." } else { "Not installed. Without it the chat cannot run there." };
        Requirement::new("python", "Python (runs the chat)", found, detail, Some(ManualFixes::python(facts)), InstallOffers::offer(MissingPart::Python, facts))
    }

    /// Having sudo is not a requirement: without it the engine lives in a folder of the login user. Both answers are fine, only the sentence differs.
    pub fn admin(facts: &RemoteFacts) -> Requirement {
        let detail = match facts.sudo {
            SudoAccess::Passwordless => "Yes. The engine can get its own user.".to_string(),
            SudoAccess::Password => "Yes, with a password. The engine can get its own user.".to_string(),
            SudoAccess::None => format!("No. The engine goes in a folder of {} instead of getting its own user.", facts.user),
        };
        Requirement::new("admin", "Admin rights (sudo)", true, detail, None, None)
    }

    pub fn port(facts: &RemoteFacts) -> Requirement {
        let label = format!("Port {} free", Self::AGENT_PORT);
        let port = Self::AGENT_PORT;
        let (ok, detail, fix) = match facts.port_9101_free {
            Some(true) if facts.port_9101_ours => {
                (true, "MetaService's own program from an earlier install is running there. Adding the computer replaces it.".to_string(), None)
            }
            Some(true) => (true, "Nothing uses it.".to_string(), None),
            Some(false) => (
                false,
                format!("Something already listens on {port}. Stop it first, or MetaService cannot start there."),
                Some(format!("Stop what uses port {port} there (`ss -ltnp | grep {port}` shows what it is), then check again.")),
            ),
            None => (true, "Could not check it.".to_string(), None),
        };
        Requirement::new("port", label, ok, detail, fix, None)
    }
}

#[cfg(test)]
#[path = "remote_verify_tests.rs"]
mod tests;
