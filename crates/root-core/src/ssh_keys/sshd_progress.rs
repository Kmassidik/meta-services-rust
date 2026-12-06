//! Per-VM sshd setup progress, timeout, and retry rules (`SshdProgress.swift`).

use serde::{Deserialize, Serialize};

const FIRST_PRINTABLE: u32 = 0x20;
const DELETE_CHAR: u32 = 0x7F;

/// Phase of applying SSH keys and setting up `sshd` inside a VM.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SshdPhase {
    Idle,
    Installing,
    Failed,
}

impl SshdPhase {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Installing => "installing",
            Self::Failed => "failed",
        }
    }

    pub fn from_str_opt(raw: &str) -> Option<Self> {
        match raw {
            "idle" => Some(Self::Idle),
            "installing" => Some(Self::Installing),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

/// Stored progress of one VM's SSH apply, with timeout and retry rules.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshdProgress {
    pub phase: SshdPhase,
    pub message: Option<String>,
    pub since: Option<i64>,
}

impl SshdProgress {
    pub const INSTALLING_TIMEOUT_SECONDS: i64 = 6 * 60;
    pub const RETRY_WAIT_SECONDS: i64 = 60;
    pub const INTERRUPTED_MESSAGE: &'static str =
        "Setting up SSH did not finish. The parent may have restarted. Try again.";
    pub const OLD_HELPER_MESSAGE: &'static str =
        "This machine's helper is too old to set up SSH inside the VM. Update the helper in Environment.";
    pub const UNCLEAR_FAILURE_MESSAGE: &'static str =
        "Setting up SSH inside the VM failed. Try again.";
    pub const MAX_MESSAGE_CHARACTERS: usize = 300;

    pub fn new(phase: SshdPhase, message: Option<String>, since: Option<i64>) -> Self {
        Self {
            phase,
            message,
            since,
        }
    }

    pub fn idle() -> Self {
        Self {
            phase: SshdPhase::Idle,
            message: None,
            since: None,
        }
    }

    pub fn at_time(&self, now: i64) -> Self {
        if self.phase != SshdPhase::Installing {
            return self.clone();
        }
        let Some(since) = self.since else {
            return self.clone();
        };
        if now - since < Self::INSTALLING_TIMEOUT_SECONDS {
            return self.clone();
        }
        Self {
            phase: SshdPhase::Failed,
            message: Some(Self::INTERRUPTED_MESSAGE.to_string()),
            since: Some(since + Self::INSTALLING_TIMEOUT_SECONDS),
        }
    }

    pub fn may_start_from_heartbeat(&self, now: i64) -> bool {
        let current = self.at_time(now);
        match current.phase {
            SshdPhase::Idle => true,
            SshdPhase::Installing => false,
            SshdPhase::Failed => now - current.since.unwrap_or(0) >= Self::RETRY_WAIT_SECONDS,
        }
    }

    pub fn failure_message(helper_text: Option<&str>) -> String {
        let printable: String = helper_text
            .unwrap_or("")
            .chars()
            .filter(|&c| {
                let v = c as u32;
                v >= FIRST_PRINTABLE && v != DELETE_CHAR
            })
            .collect();
        let line = printable.trim();
        if line.is_empty() {
            return Self::UNCLEAR_FAILURE_MESSAGE.to_string();
        }
        line.chars().take(Self::MAX_MESSAGE_CHARACTERS).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sshd_progress_timeout_retry_and_message_cleaning() {
        let start = 1_800_000_000;
        let installing = SshdProgress::new(SshdPhase::Installing, None, Some(start));
        assert_eq!(
            installing.at_time(start + SshdProgress::INSTALLING_TIMEOUT_SECONDS - 1),
            installing
        );
        let timed = installing.at_time(start + SshdProgress::INSTALLING_TIMEOUT_SECONDS);
        assert_eq!(timed.phase, SshdPhase::Failed);
        assert_eq!(timed.message.as_deref(), Some(SshdProgress::INTERRUPTED_MESSAGE));
        assert_eq!(timed.since, Some(start + SshdProgress::INSTALLING_TIMEOUT_SECONDS));

        assert!(!installing.may_start_from_heartbeat(start + 1));
        assert!(SshdProgress::idle().may_start_from_heartbeat(start));

        let failed = SshdProgress::new(SshdPhase::Failed, Some("x".into()), Some(start));
        assert!(!failed.may_start_from_heartbeat(start + SshdProgress::RETRY_WAIT_SECONDS - 1));
        assert!(failed.may_start_from_heartbeat(start + SshdProgress::RETRY_WAIT_SECONDS));

        let limit_plus_wait =
            start + SshdProgress::INSTALLING_TIMEOUT_SECONDS + SshdProgress::RETRY_WAIT_SECONDS;
        assert!(!installing.may_start_from_heartbeat(limit_plus_wait - 1));
        assert!(installing.may_start_from_heartbeat(limit_plus_wait));

        assert_eq!(
            SshdProgress::failure_message(Some("line one\nline two\x07")),
            "line oneline two"
        );
        assert_eq!(
            SshdProgress::failure_message(None),
            SshdProgress::UNCLEAR_FAILURE_MESSAGE
        );
        assert_eq!(
            SshdProgress::failure_message(Some(" \n ")),
            SshdProgress::UNCLEAR_FAILURE_MESSAGE
        );
        assert_eq!(
            SshdProgress::failure_message(Some(&"a".repeat(1000))).chars().count(),
            SshdProgress::MAX_MESSAGE_CHARACTERS
        );
    }
}
