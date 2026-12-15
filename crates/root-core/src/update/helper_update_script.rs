//! Atomic helper binary replacement, health check, autostart registration, and rollback script (`HelperUpdateScript.swift`).

use crate::strict::Shell;
use crate::update::{AgentBuild, HelperUpdateOwner};
use serde::{Deserialize, Serialize};

const EXIT_NEEDS_OWNER: u32 = 3;
const MAX_PLAIN_LOGIN_LEN: usize = 32;

/// Error returned when trying to build an update script for an invalid SHA-256 digest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum HelperUpdateScriptError {
    #[error("expected build must be 64 lowercase hex digits")]
    BadBuild,
}

/// Sanitized outcome returned to the panel after running the helper update script.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelperUpdateResult {
    pub result: String,
    pub message: String,
}

impl HelperUpdateResult {
    pub fn new(result: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            result: result.into(),
            message: message.into(),
        }
    }
}

/// Builds the remote `/bin/sh` helper replacement script and maps its `ms-code:` marker to plain words.
pub struct HelperUpdateScript;

impl HelperUpdateScript {
    pub const SETTLE_SECONDS: u32 = 8;
    pub const STOP_WAIT_SECONDS: u32 = 10;
    pub const ANSWER_SECONDS: u32 = 3;
    const CODE_MARKER: &'static str = "ms-code:";
    const LINGER_CODE: &'static str = "updated_linger";
    const NOT_YET_STARTING: &'static str =
        "The helper was replaced with the newest one and it is running. It does not start again after a restart yet: ";
    const KEEP_RUNNING: &'static str = " Your VMs keep running.";

    pub const CODES: [&'static str; 13] = [
        "checksum",
        "keep_failed",
        "no_box",
        "no_checker",
        "not_ours",
        "receive_failed",
        "rollback_failed",
        "rolled_back",
        "stop_failed",
        "updated",
        "updated_autologin",
        "updated_linger",
        "updated_no_autostart",
    ];

    pub fn make(
        box_path: &str,
        agent_port: i64,
        expected_build: &str,
    ) -> Result<String, HelperUpdateScriptError> {
        if !AgentBuild::is_valid(expected_build) {
            return Err(HelperUpdateScriptError::BadBuild);
        }
        let quoted_box = Shell::quote(box_path);
        let quoted_want = Shell::quote(expected_build);
        let owner_lines = HelperUpdateOwner::lines();
        let autostart_lines = autostart_update_lines();
        Ok(format!(
            r#"set -u
umask 077
box={quoted_box}; port={agent_port}; want={quoted_want}
say() {{ printf 'ms-code: %s\n' "$1"; exit 0; }}
sum() {{ {{ shasum -a 256 "$1" 2>/dev/null || sha256sum "$1" 2>/dev/null; }} | cut -d' ' -f1; }}
alive() {{
  pid=$(cat state/agent.pid 2>/dev/null) || return 1
  [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null || return 1
  if command -v curl >/dev/null 2>&1; then
    code=$(curl -s -o /dev/null -m {answer} -w '%{{http_code}}' "http://127.0.0.1:$port/" 2>/dev/null); [ -n "$code" ] && [ "$code" != 000 ]; return
  fi
  if command -v nc >/dev/null 2>&1; then nc -z 127.0.0.1 "$port" >/dev/null 2>&1; return; fi
  return 0
}}
cd "$box" 2>/dev/null || say no_box
grep -q '"made_by":"metaservice"' manifest.json 2>/dev/null || say not_ours
[ -f bin/metaservice-agent ] || say no_box
{owner_lines}
[ -n "$(sum bin/metaservice-agent)" ] || say no_checker
if [ ! -s bin/metaservice-agent.new ]; then
  cat > bin/metaservice-agent.new || {{ rm -f bin/metaservice-agent.new; say receive_failed; }}
fi
[ "$(sum bin/metaservice-agent.new)" = "$want" ] || {{ rm -f bin/metaservice-agent.new; say checksum; }}
chmod 700 bin/metaservice-agent.new
short=$(sum bin/metaservice-agent | cut -c1-8); [ -n "$short" ] || short=old
keep="bin/metaservice-agent.before-$short"
cp -p bin/metaservice-agent "$keep" || {{ rm -f bin/metaservice-agent.new; say keep_failed; }}
for older in bin/metaservice-agent.before-*; do [ "$older" = "$keep" ] || rm -f "$older"; done
oldpid=$(cat state/agent.pid 2>/dev/null || true)
halt
waited=0
while [ -n "$oldpid" ] && kill -0 "$oldpid" 2>/dev/null && [ "$waited" -lt {stop_wait} ]; do sleep 1; waited=$((waited + 1)); done
if [ -n "$oldpid" ] && kill -0 "$oldpid" 2>/dev/null; then rm -f bin/metaservice-agent.new; say stop_failed; fi
mv -f bin/metaservice-agent.new bin/metaservice-agent
launch
sleep {settle}
if alive; then
  {autostart_lines}
fi
halt
sleep 1
cp -p "$keep" bin/metaservice-agent
launch
sleep {settle}
alive && say rolled_back
say rollback_failed
"#,
            answer = Self::ANSWER_SECONDS,
            stop_wait = Self::STOP_WAIT_SECONDS,
            settle = Self::SETTLE_SECONDS,
        ))
    }

    pub fn code(output: &str) -> &'static str {
        let last_word = output
            .lines()
            .filter_map(|line| line.strip_prefix(Self::CODE_MARKER))
            .next_back()
            .map(str::trim);
        let Some(word) = last_word else {
            return "unknown";
        };
        Self::CODES.iter().copied().find(|&c| c == word).unwrap_or("unknown")
    }

    pub fn outcome(output: &str, login: &str) -> HelperUpdateResult {
        let word = Self::code(output);
        if word == Self::LINGER_CODE {
            let msg = format!(
                "{}{}{}",
                Self::NOT_YET_STARTING,
                owner_step(false, login),
                Self::KEEP_RUNNING
            );
            return HelperUpdateResult::new("updated", msg);
        }
        let (result, message) = fixed_answer(word);
        HelperUpdateResult::new(result, message)
    }
}

fn autostart_update_lines() -> String {
    format!(
        r#"./bin/metaservice-agent autostart on --box "$box" >> logs/agent.log 2>&1; rc=$?
  [ "$rc" != 0 ] || say updated
  [ "$rc" != {needs_owner} ] || [ "$(uname -s)" != Darwin ] || say updated_autologin
  [ "$rc" != {needs_owner} ] || say updated_linger
  say updated_no_autostart"#,
        needs_owner = EXIT_NEEDS_OWNER,
    )
}

fn owner_step(is_mac: bool, login: &str) -> String {
    if is_mac {
        return "turn on automatic login for this user on the Mac (System Settings, Users & Groups)."
            .to_string();
    }
    let name = if is_plain_login(login) { login } else { "<login>" };
    format!("run `sudo loginctl enable-linger {name}` once on that computer.")
}

fn is_plain_login(user: &str) -> bool {
    !user.is_empty()
        && user.len() <= MAX_PLAIN_LOGIN_LEN
        && user
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn fixed_answer(code: &str) -> (&'static str, String) {
    match code {
        "updated" => (
            "updated",
            "The helper was replaced with the newest one and it is running. It also starts again by itself after a restart of that computer. Your VMs keep running.".into(),
        ),
        "updated_autologin" => (
            "updated",
            format!(
                "{}{}{}",
                HelperUpdateScript::NOT_YET_STARTING,
                owner_step(true, ""),
                HelperUpdateScript::KEEP_RUNNING
            ),
        ),
        "updated_no_autostart" => (
            "updated",
            "The helper was replaced with the newest one and it is running, but it could not be set to start again by itself after a restart (the reason is in logs/agent.log in the MetaService folder). After a restart, run start.sh in that folder. Your VMs keep running.".into(),
        ),
        "rolled_back" => (
            "rolled_back",
            "The new helper did not start, so the old one was put back and is running again. Nothing was lost.".into(),
        ),
        "rollback_failed" => (
            "failed",
            "The new helper did not start and the old one could not be put back. Look at logs/agent.log in the MetaService folder on that computer.".into(),
        ),
        "checksum" => (
            "failed",
            "The program that arrived is not the one that was sent (its checksum is different). Nothing was changed.".into(),
        ),
        "receive_failed" => (
            "failed",
            "The program could not be copied to that computer. Nothing was changed.".into(),
        ),
        "not_ours" => (
            "failed",
            "That folder is not a MetaService box, so nothing was changed.".into(),
        ),
        "no_box" => (
            "failed",
            "The MetaService folder or its program is not on that computer any more. Remove the machine and add it again.".into(),
        ),
        "no_checker" => (
            "failed",
            "That computer has neither shasum nor sha256sum, so the copy cannot be checked. Nothing was changed.".into(),
        ),
        "keep_failed" => (
            "failed",
            "The old program could not be kept as a copy, so nothing was changed.".into(),
        ),
        "stop_failed" => (
            "failed",
            "The old helper did not stop in time, so nothing was changed.".into(),
        ),
        _ => (
            "failed",
            "That computer did not give an answer the parent understands. Look at logs/agent.log in the MetaService folder on that computer.".into(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_structure_quoting_autostart_order_and_outcomes() {
        let build = "c".repeat(64);
        let text = HelperUpdateScript::make("/Users/kurnia/metaservice-box", 9101, &build).unwrap();
        assert!(text.contains(&build));
        assert!(text.contains("made_by"));
        assert!(text.contains("bin/metaservice-agent.new"));
        assert!(text.contains("metaservice-agent.before-"));
        assert!(text.contains("stop.sh") && text.contains("start.sh"));
        assert!(text.contains(&format!("sleep {}", HelperUpdateScript::SETTLE_SECONDS)));
        assert!(text.contains("say rolled_back") && text.contains("say rollback_failed"));
        assert!(!text.contains("rm -rf"));

        let state_lines: Vec<&str> = text.lines().filter(|l| l.contains("state")).collect();
        assert!(!state_lines.is_empty());
        assert!(state_lines.iter().all(|l| l.contains("agent.pid")));

        let quoted = HelperUpdateScript::make("/tmp/it's a box", 9101, &build).unwrap();
        assert!(quoted.contains("'/tmp/it'\\''s a box'"));
        assert_eq!(
            HelperUpdateScript::make("/b", 9101, "$(reboot)"),
            Err(HelperUpdateScriptError::BadBuild)
        );
        assert_eq!(
            HelperUpdateScript::make("/b", 9101, &build.to_uppercase()),
            Err(HelperUpdateScriptError::BadBuild)
        );

        let mv_pos = text.find("mv -f bin/metaservice-agent.new bin/metaservice-agent").unwrap();
        let alive_pos = text[mv_pos..].find("if alive; then").unwrap() + mv_pos;
        let auto_pos = text[alive_pos..].find("./bin/metaservice-agent autostart on --box \"$box\"").unwrap() + alive_pos;
        let rb_pos = text.find("cp -p \"$keep\" bin/metaservice-agent").unwrap();
        assert!(auto_pos < rb_pos);
        assert_eq!(text.matches("autostart on").count(), 1);

        for code in HelperUpdateScript::CODES {
            let res = HelperUpdateScript::outcome(&format!("noise\nms-code: {code}\n"), "");
            assert!(!res.message.is_empty(), "{code}");
            assert!(["updated", "rolled_back", "failed"].contains(&res.result.as_str()));
        }

        let linger = HelperUpdateScript::outcome("ms-code: updated_linger\n", "kurnia");
        assert_eq!(linger.result, "updated");
        assert!(linger.message.contains("`sudo loginctl enable-linger kurnia`"));
        assert!(!HelperUpdateScript::outcome("ms-code: updated_linger\n", "a b; reboot")
            .message
            .contains("reboot"));

        let unknown = HelperUpdateScript::outcome("ms-code: <script>alert(1)</script>\n", "");
        assert_eq!(unknown.result, "failed");
        assert!(!unknown.message.contains("script"));
        assert_eq!(
            HelperUpdateScript::outcome("ms-code: updated\nms-code: checksum\n", "").result,
            "failed"
        );
    }
}
