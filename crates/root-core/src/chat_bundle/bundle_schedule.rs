//! Auto-pin retry and uninstall-preservation schedule for chat bundles (`BundleSchedule.swift`).

use crate::machines::BundleCommandKind;
use chrono::{DateTime, Utc};

/// Summary of the most recent chat bundle command on a machine or VM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleCommandFacts {
    pub kind: BundleCommandKind,
    pub state: String,
    pub finished_at: Option<i64>,
}

impl BundleCommandFacts {
    pub fn new(kind: BundleCommandKind, state: impl Into<String>, finished_at: Option<i64>) -> Self {
        Self {
            kind,
            state: state.into(),
            finished_at,
        }
    }
}

/// Decides when the parent may automatically schedule a `bundle_install` to reach the pinned version.
pub struct BundleSchedule;

impl BundleSchedule {
    pub const RETRY_AFTER_SECONDS: i64 = 300;

    pub fn is_due(last: Option<&BundleCommandFacts>, now: i64) -> bool {
        let Some(last) = last else {
            return true;
        };
        if last.kind != BundleCommandKind::Install {
            return false;
        }
        if last.state != "failed" {
            return last.state == "succeeded";
        }
        let Some(finished) = last.finished_at else {
            return false;
        };
        now - finished > Self::RETRY_AFTER_SECONDS
    }

    pub fn is_due_dt(last: Option<&BundleCommandFacts>, now: DateTime<Utc>) -> bool {
        Self::is_due(last, now.timestamp())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedule_respects_in_flight_retry_backoff_and_manual_uninstall() {
        let now = 1_800_000_000;
        assert!(BundleSchedule::is_due(None, now));
        assert!(!BundleSchedule::is_due(
            Some(&BundleCommandFacts::new(BundleCommandKind::Install, "running", None)),
            now
        ));
        assert!(!BundleSchedule::is_due(
            Some(&BundleCommandFacts::new(BundleCommandKind::Install, "queued", None)),
            now
        ));
        assert!(BundleSchedule::is_due(
            Some(&BundleCommandFacts::new(
                BundleCommandKind::Install,
                "succeeded",
                Some(now - 5)
            )),
            now
        ));

        assert!(!BundleSchedule::is_due(
            Some(&BundleCommandFacts::new(
                BundleCommandKind::Install,
                "failed",
                Some(now - (BundleSchedule::RETRY_AFTER_SECONDS - 1))
            )),
            now
        ));
        assert!(BundleSchedule::is_due(
            Some(&BundleCommandFacts::new(
                BundleCommandKind::Install,
                "failed",
                Some(now - (BundleSchedule::RETRY_AFTER_SECONDS + 1))
            )),
            now
        ));
        assert!(!BundleSchedule::is_due(
            Some(&BundleCommandFacts::new(BundleCommandKind::Install, "failed", None)),
            now
        ));

        for state in ["queued", "running", "succeeded", "failed"] {
            assert!(
                !BundleSchedule::is_due(
                    Some(&BundleCommandFacts::new(
                        BundleCommandKind::Uninstall,
                        state,
                        Some(now - 100_000)
                    )),
                    now
                ),
                "{state}"
            );
        }
    }
}
