//! User-facing notification payloads generated when a job reaches a final state (`JobNotice.swift`).

use crate::jobs::JobState;
use serde::{Deserialize, Serialize};

/// Plain-language notification text produced when a job finishes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobNotice {
    pub kind: String,
    pub title: String,
    pub detail: String,
}

impl JobNotice {
    pub const MAX_NAME: usize = 40;
    pub const MAX_TITLE: usize = 80;
    pub const MAX_DETAIL: usize = 200;
    const FALLBACK_LABEL: &'static str = "Job";

    pub fn kind_for_state(state: &str) -> Option<&'static str> {
        match state {
            JobState::SUCCEEDED => Some("job_succeeded"),
            JobState::FAILED => Some("job_failed"),
            JobState::TIMED_OUT => Some("job_timed_out"),
            JobState::LOST_CONTACT => Some("job_lost_contact"),
            _ => None,
        }
    }

    pub fn make(
        job_type: &str,
        state: &str,
        machine: &str,
        workload: Option<&str>,
        minutes: i64,
    ) -> Option<Self> {
        let kind = Self::kind_for_state(state)?;
        let label = label_for_type(job_type);
        let clean_machine = Self::clean(machine);
        let target = match workload {
            Some(wl) => format!("{} on {clean_machine}", Self::clean(wl)),
            None => clean_machine,
        };
        let (title, detail) = match state {
            JobState::SUCCEEDED => (
                format!("{label} finished"),
                format!("{label} for {target} finished."),
            ),
            JobState::FAILED => (
                format!("{label} failed"),
                format!(
                    "{label} for {target} did not finish. Open the job to see why, then try again."
                ),
            ),
            JobState::TIMED_OUT => (
                format!("{label} took too long"),
                format!(
                    "{label} for {target} ran longer than {minutes} minutes. The machine may still be working: check it before trying again."
                ),
            ),
            _ => (
                format!("{label}: lost contact"),
                format!(
                    "The machine stopped answering during {label} for {target}. It may still be working: check it before trying again."
                ),
            ),
        };
        Some(Self {
            kind: kind.to_string(),
            title: title.chars().take(Self::MAX_TITLE).collect(),
            detail: detail.chars().take(Self::MAX_DETAIL).collect(),
        })
    }

    pub fn clean(text: &str) -> String {
        let kept: String = text
            .chars()
            .filter(|&c| !c.is_control() && !matches!(c, '\n' | '\r' | '\u{0085}' | '\u{2028}' | '\u{2029}'))
            .collect();
        kept.trim().chars().take(Self::MAX_NAME).collect()
    }
}

fn label_for_type(job_type: &str) -> &'static str {
    match job_type {
        "create" => "Create VM",
        "delete" => "Delete VM",
        "start" => "Start VM",
        "stop" => "Stop VM",
        "bundle_install" => "Install chat",
        "bundle_uninstall" => "Remove chat",
        "restart" => "Restart service",
        _ => JobNotice::FALLBACK_LABEL,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn final_states_map_to_kinds_and_non_final_returns_none() {
        let kinds: Vec<String> = ["succeeded", "failed", "timed_out", "lost_contact"]
            .iter()
            .filter_map(|st| JobNotice::make("delete", st, "rtx", Some("vm-1"), 30).map(|n| n.kind))
            .collect();
        assert_eq!(
            kinds,
            vec!["job_succeeded", "job_failed", "job_timed_out", "job_lost_contact"]
        );
        assert_eq!(JobNotice::make("delete", "running", "rtx", None, 30), None);
    }

    #[test]
    fn fixed_text_and_control_character_stripping() {
        let notice = JobNotice::make("delete", "failed", "rtx", Some("vm-1"), 30).unwrap();
        assert_eq!(notice.title, "Delete VM failed");
        assert_eq!(
            notice.detail,
            "Delete VM for vm-1 on rtx did not finish. Open the job to see why, then try again."
        );

        let hostile = format!("rtx\x1b[31m\nINJECT\x07{}", "x".repeat(500));
        let timed = JobNotice::make("create", "timed_out", &hostile, None, 20).unwrap();
        let combined = format!("{}{}", timed.title, timed.detail);
        assert!(!combined.chars().any(|c| c.is_control()));
        assert!(timed.title.chars().count() <= JobNotice::MAX_TITLE);
        assert!(timed.detail.chars().count() <= JobNotice::MAX_DETAIL);
        assert!(JobNotice::clean(&hostile).chars().count() <= JobNotice::MAX_NAME);

        assert_eq!(
            JobNotice::make("mystery", "succeeded", "m", None, 30)
                .unwrap()
                .title,
            "Job finished"
        );
    }
}
