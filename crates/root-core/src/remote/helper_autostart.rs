//! The helper's own `autostart on` verb, as the install and the update call it: after the helper
//! has started and answered. Its exit code is the whole answer: 0 is fully in place, 3 is
//! "written, one step for the owner", anything else is a failure that is told plainly and never
//! stops the install or the update. The sentences are fixed text.

use super::install_plan::InstallPlan;
use super::missing::autostart_script::AutostartScript;
use crate::strict::Shell;

pub struct HelperAutostart;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutostartResult {
    Effective,
    NeedsOwner,
    Failed,
}

const MAC_SYSTEM_NAME: &str = "Darwin";

impl HelperAutostart {
    pub const EXIT_NEEDS_OWNER: i32 = 3;
    pub const EXIT_MARKER: &'static str = "ms-autostart-exit:";
    pub const SYSTEM_MARKER: &'static str = "ms-autostart-system:";
    pub const VERB: &'static str = "autostart on";

    pub fn program() -> String {
        format!("./bin/{}", InstallPlan::PROGRAM_NAME)
    }

    /// Run on the other computer after the helper answered. It always ends with the exit marker.
    pub fn install_script(box_dir: &str) -> String {
        let (program, verb, exit, system) = (Self::program(), Self::VERB, Self::EXIT_MARKER, Self::SYSTEM_MARKER);
        let quoted = Shell::quote(box_dir);
        format!("cd {quoted} && {program} {verb} --box {quoted} >> logs/agent.log 2>&1; echo \"{exit} $?\"; echo \"{system} $(uname -s)\"\n")
    }

    /// Whether the computer said it is a Mac (`uname -s` is Darwin); anything else is read as Linux.
    pub fn is_mac(output: &str) -> bool {
        output.lines().any(|line| line.starts_with(Self::SYSTEM_MARKER) && line.ends_with(MAC_SYSTEM_NAME))
    }

    /// The last marker of the output; a missing or odd one is a failure.
    pub fn result(output: &str) -> AutostartResult {
        let code = output
            .lines()
            .filter(|line| line.starts_with(Self::EXIT_MARKER))
            .last()
            .and_then(|line| line[Self::EXIT_MARKER.len()..].trim().parse::<i32>().ok());
        match code {
            Some(0) => AutostartResult::Effective,
            Some(Self::EXIT_NEEDS_OWNER) => AutostartResult::NeedsOwner,
            _ => AutostartResult::Failed,
        }
    }

    pub fn install_sentence(result: AutostartResult, is_mac: bool, login: &str) -> String {
        match result {
            AutostartResult::Effective => "It starts again by itself after a restart of that computer.".to_string(),
            AutostartResult::NeedsOwner => format!("Installed. One step is left for the owner so it starts again after a restart: {}", Self::owner_step(is_mac, login)),
            AutostartResult::Failed => "It could not be set to start again by itself after a restart (the reason is in logs/agent.log in the box); after a restart, run start.sh in the box.".to_string(),
        }
    }

    /// The one thing the owner does. The login is shown only when it is a plain name.
    pub fn owner_step(is_mac: bool, login: &str) -> String {
        if is_mac {
            return "turn on automatic login for this user on the Mac (System Settings, Users & Groups).".to_string();
        }
        let name = if AutostartScript::is_plain_login(login) { login } else { "<login>" };
        format!("run `sudo loginctl enable-linger {name}` once on that computer.")
    }

    /// Lines for the update script: run for the NEW program once it answered. A failure is logged and never fails the update.
    pub fn update_lines() -> String {
        let (verb, code) = (Self::VERB, Self::EXIT_NEEDS_OWNER);
        format!(
            "./bin/metaservice-agent {verb} --box \"$box\" >> logs/agent.log 2>&1; rc=$?\n      [ \"$rc\" != 0 ] || say updated\n      [ \"$rc\" != {code} ] || [ \"$(uname -s)\" != Darwin ] || say updated_autologin\n      [ \"$rc\" != {code} ] || say updated_linger\n      say updated_no_autostart"
        )
    }
}

#[cfg(test)]
#[path = "helper_autostart_tests.rs"]
mod tests;
