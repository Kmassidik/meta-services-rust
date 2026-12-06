//! Job states, known progress steps, per-type timeouts, and watchdog verdicts (`JobRules.swift`).

use crate::machines::OrderFollowing;
use chrono::{DateTime, Utc};

const SECONDS_PER_MINUTE: i64 = 60;

/// Command/job lifecycle state constants and final-state check.
pub struct JobState;

impl JobState {
    pub const QUEUED: &'static str = "queued";
    pub const RUNNING: &'static str = "running";
    pub const SUCCEEDED: &'static str = "succeeded";
    pub const FAILED: &'static str = "failed";
    pub const TIMED_OUT: &'static str = "timed_out";
    pub const LOST_CONTACT: &'static str = "lost_contact";

    pub const FINALS: [&'static str; 4] = [
        Self::SUCCEEDED,
        Self::FAILED,
        Self::TIMED_OUT,
        Self::LOST_CONTACT,
    ];

    pub fn is_final(state: &str) -> bool {
        Self::FINALS.contains(&state)
    }
}

/// Fixed allow-list of progress step labels a helper may report.
pub struct JobSteps;

impl JobSteps {
    pub const CHECKING: &'static str = "Checking the machine";
    pub const STOPPING: &'static str = "Stopping the machine";
    pub const BACKING_UP: &'static str = "Backing up (this can take several minutes for big disks)";
    pub const DELETING: &'static str = "Deleting";
    pub const CREATING: &'static str = "Creating the machine";
    pub const DONE: &'static str = "Done";

    pub const ALL: [&'static str; 6] = [
        Self::CHECKING,
        Self::STOPPING,
        Self::BACKING_UP,
        Self::DELETING,
        Self::CREATING,
        Self::DONE,
    ];

    pub fn is_known(text: &str) -> bool {
        Self::ALL.contains(&text)
    }
}

/// Per-job-type timeout table in seconds.
pub struct JobLimits;

impl JobLimits {
    pub const DELETE_SECONDS: i64 = 30 * SECONDS_PER_MINUTE;
    pub const CREATE_SECONDS: i64 = 20 * SECONDS_PER_MINUTE;
    pub const UPDATE_HELPER_SECONDS: i64 = 5 * SECONDS_PER_MINUTE;

    pub fn seconds(job_type: &str) -> i64 {
        match job_type {
            "delete" => Self::DELETE_SECONDS,
            "create" => Self::CREATE_SECONDS,
            "helper_update" => Self::UPDATE_HELPER_SECONDS,
            _ => OrderFollowing::GIVE_UP_AFTER_SECONDS,
        }
    }
}

/// Action to take for an unfinished job based on elapsed time and silent polls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobVerdict {
    KeepWaiting,
    TimedOut { reason: String },
    LostContact { reason: String },
}

/// Evaluates whether an unfinished job should keep waiting, time out, or close as lost contact.
pub struct JobWatch;

impl JobWatch {
    pub const NEVER_RECEIVED_REASON: &'static str =
        "The machine never received this job. Nothing was changed. Try again.";

    pub fn verdict(
        job_type: &str,
        created_at: i64,
        now: i64,
        silent_polls: i64,
        step: Option<&str>,
    ) -> JobVerdict {
        let limit = JobLimits::seconds(job_type);
        if now - created_at > limit {
            return JobVerdict::TimedOut {
                reason: Self::timed_out_reason(limit, step),
            };
        }
        if silent_polls >= OrderFollowing::LOST_CONTACT_AFTER_POLLS {
            return JobVerdict::LostContact {
                reason: Self::lost_contact_reason(step),
            };
        }
        JobVerdict::KeepWaiting
    }

    pub fn verdict_dt(
        job_type: &str,
        created_at: DateTime<Utc>,
        now: DateTime<Utc>,
        silent_polls: i64,
        step: Option<&str>,
    ) -> JobVerdict {
        Self::verdict(
            job_type,
            created_at.timestamp(),
            now.timestamp(),
            silent_polls,
            step,
        )
    }

    pub fn timed_out_reason(limit_seconds: i64, step: Option<&str>) -> String {
        let minutes = (limit_seconds / SECONDS_PER_MINUTE).max(1);
        let place = step
            .map(|s| format!(" It was at: {s}."))
            .unwrap_or_default();
        format!(
            "It took longer than {minutes} minutes, so Meta stopped waiting.{place} The machine may still be working: check it before trying again."
        )
    }

    pub fn lost_contact_reason(step: Option<&str>) -> String {
        let place = step
            .map(|s| format!(" The last step it reported was: {s}."))
            .unwrap_or_default();
        format!(
            "The machine stopped answering.{place} It may still be working: check it before trying again."
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_match_agreed_numbers_and_exceed_helper_create() {
        assert_eq!(JobLimits::seconds("delete"), 30 * 60);
        assert_eq!(JobLimits::seconds("create"), 20 * 60);
        assert_eq!(JobLimits::seconds("helper_update"), 5 * 60);
        assert_eq!(JobLimits::seconds("start"), OrderFollowing::GIVE_UP_AFTER_SECONDS);
        assert!(JobLimits::CREATE_SECONDS > OrderFollowing::LONGEST_CREATE_SECONDS);
    }

    #[test]
    fn watch_verdict_handles_timeout_silence_and_priority() {
        let start = 1_800_000_000;
        let late = start + JobLimits::DELETE_SECONDS + 1;
        match JobWatch::verdict("delete", start, late, 0, Some(JobSteps::BACKING_UP)) {
            JobVerdict::TimedOut { reason } => {
                assert!(reason.contains("30 minutes"));
                assert!(reason.contains(JobSteps::BACKING_UP));
            }
            other => panic!("expected timed out, got {other:?}"),
        }

        assert_eq!(
            JobWatch::verdict("delete", start, start + 60, 10, None),
            JobVerdict::KeepWaiting
        );
        assert_eq!(
            JobWatch::verdict("create", start, start + JobLimits::CREATE_SECONDS, 0, None),
            JobVerdict::KeepWaiting
        );

        match JobWatch::verdict(
            "delete",
            start,
            start + 400,
            OrderFollowing::LOST_CONTACT_AFTER_POLLS,
            Some(JobSteps::DELETING),
        ) {
            JobVerdict::LostContact { reason } => assert!(reason.contains(JobSteps::DELETING)),
            other => panic!("expected lost contact, got {other:?}"),
        }

        match JobWatch::verdict("start", start, start, 999, None) {
            JobVerdict::LostContact { reason } => assert!(!reason.contains("last step")),
            other => panic!("expected lost contact, got {other:?}"),
        }

        let both = start + JobLimits::CREATE_SECONDS + 5;
        assert!(matches!(
            JobWatch::verdict("create", start, both, 999, None),
            JobVerdict::TimedOut { .. }
        ));
    }

    #[test]
    fn fixed_steps_and_final_states() {
        for step in JobSteps::ALL {
            assert!(JobSteps::is_known(step));
        }
        assert!(!JobSteps::is_known("incus export exited with 1: secret"));
        assert!(!JobSteps::is_known(""));

        for st in ["succeeded", "failed", "timed_out", "lost_contact"] {
            assert!(JobState::is_final(st));
        }
        for st in ["queued", "running"] {
            assert!(!JobState::is_final(st));
        }
    }
}
