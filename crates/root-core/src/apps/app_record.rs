//! Per-VM app installation state and timeout/retry transitions (`AppRecord.swift`).

use serde::{Deserialize, Serialize};

/// Lifecycle phase of setting up an app inside a VM.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppPhase {
    None,
    Installing,
    Ready,
    Failed,
}

impl AppPhase {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Installing => "installing",
            Self::Ready => "ready",
            Self::Failed => "failed",
        }
    }

    pub fn from_str_opt(raw: &str) -> Option<Self> {
        match raw {
            "none" => Some(Self::None),
            "installing" => Some(Self::Installing),
            "ready" => Some(Self::Ready),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

/// Stored app installation record for one workload, with pure time-based timeout and retry evaluation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppRecord {
    pub app: String,
    pub phase: AppPhase,
    pub message: Option<String>,
    pub version: Option<String>,
    #[serde(alias = "installerSha256")]
    pub installer_sha256: Option<String>,
    #[serde(default, alias = "logTail")]
    pub log_tail: Vec<String>,
    #[serde(alias = "startedAt")]
    pub started_at: Option<i64>,
    #[serde(alias = "updatedAt")]
    pub updated_at: i64,
}

impl AppRecord {
    pub const INSTALLING_TIMEOUT_SECONDS: i64 = 30 * 60;
    pub const RETRY_WAIT_SECONDS: i64 = 60;
    pub const INTERRUPTED_MESSAGE: &'static str =
        "Setting up the app did not finish. The parent may have restarted. Try again.";
    pub const UNCLEAR_FAILURE_MESSAGE: &'static str = "Setting up the app failed. Try again.";

    #[allow(clippy::too_many_arguments)]
    pub fn new(
        app: impl Into<String>,
        phase: AppPhase,
        message: Option<String>,
        version: Option<String>,
        installer_sha256: Option<String>,
        log_tail: Vec<String>,
        started_at: Option<i64>,
        updated_at: i64,
    ) -> Self {
        Self {
            app: app.into(),
            phase,
            message,
            version,
            installer_sha256,
            log_tail,
            started_at,
            updated_at,
        }
    }

    pub fn at_time(&self, now: i64) -> Self {
        if self.phase != AppPhase::Installing {
            return self.clone();
        }
        let Some(started_at) = self.started_at else {
            return self.clone();
        };
        if now - started_at < Self::INSTALLING_TIMEOUT_SECONDS {
            return self.clone();
        }
        Self {
            app: self.app.clone(),
            phase: AppPhase::Failed,
            message: Some(Self::INTERRUPTED_MESSAGE.to_string()),
            version: self.version.clone(),
            installer_sha256: self.installer_sha256.clone(),
            log_tail: self.log_tail.clone(),
            started_at: Some(started_at),
            updated_at: started_at + Self::INSTALLING_TIMEOUT_SECONDS,
        }
    }

    pub fn may_start_from_heartbeat(&self, now: i64) -> bool {
        let current = self.at_time(now);
        match current.phase {
            AppPhase::None => true,
            AppPhase::Installing | AppPhase::Ready => false,
            AppPhase::Failed => now - current.updated_at >= Self::RETRY_WAIT_SECONDS,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_record(phase: AppPhase, started_at: Option<i64>, updated_at: i64) -> AppRecord {
        AppRecord::new(
            "openclaw",
            phase,
            (phase == AppPhase::Failed).then(|| "no".into()),
            None,
            None,
            vec![],
            started_at,
            updated_at,
        )
    }

    #[test]
    fn installing_timeout_and_heartbeat_retry_rules() {
        let start = 1_800_000_000;
        assert_eq!(AppRecord::INSTALLING_TIMEOUT_SECONDS, 1800);
        assert_eq!(AppRecord::RETRY_WAIT_SECONDS, 60);

        let installing = sample_record(AppPhase::Installing, Some(start), start);
        assert_eq!(
            installing
                .at_time(start + AppRecord::INSTALLING_TIMEOUT_SECONDS - 1)
                .phase,
            AppPhase::Installing
        );
        let late = installing.at_time(start + AppRecord::INSTALLING_TIMEOUT_SECONDS);
        assert_eq!(late.phase, AppPhase::Failed);
        assert_eq!(late.message.as_deref(), Some(AppRecord::INTERRUPTED_MESSAGE));
        assert_eq!(late.updated_at, start + AppRecord::INSTALLING_TIMEOUT_SECONDS);

        for phase in [AppPhase::None, AppPhase::Ready, AppPhase::Failed] {
            let rec = sample_record(phase, None, start);
            assert_eq!(rec.at_time(start + 999_999), rec);
        }

        assert!(sample_record(AppPhase::None, None, start).may_start_from_heartbeat(start));
        assert!(!installing.may_start_from_heartbeat(start + 10));
        assert!(!sample_record(AppPhase::Ready, None, start).may_start_from_heartbeat(start + 10_000));

        let failed = sample_record(AppPhase::Failed, None, start);
        assert!(!failed.may_start_from_heartbeat(start + AppRecord::RETRY_WAIT_SECONDS - 1));
        assert!(failed.may_start_from_heartbeat(start + AppRecord::RETRY_WAIT_SECONDS));

        let timed_out = start + AppRecord::INSTALLING_TIMEOUT_SECONDS;
        assert!(!installing.may_start_from_heartbeat(timed_out + AppRecord::RETRY_WAIT_SECONDS - 1));
        assert!(installing.may_start_from_heartbeat(timed_out + AppRecord::RETRY_WAIT_SECONDS));
    }
}
