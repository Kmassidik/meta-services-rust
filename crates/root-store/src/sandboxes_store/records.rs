//! Sandbox records (`TeamRecord`, `SandboxRecord`, `NewSandbox`) and store error types.

use serde::Serialize;

use super::models::{iso_utc, SandboxShape, TeamLimitRefusal, TeamLimits};

/// Lifecycle state of a sandbox (`SandboxState.swift`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxState {
    Starting,
    Running,
    Pausing,
    Paused,
    Resuming,
    Stopping,
    Ended,
}

impl SandboxState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Running => "running",
            Self::Pausing => "pausing",
            Self::Paused => "paused",
            Self::Resuming => "resuming",
            Self::Stopping => "stopping",
            Self::Ended => "ended",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "starting" => Some(Self::Starting),
            "running" => Some(Self::Running),
            "pausing" => Some(Self::Pausing),
            "paused" => Some(Self::Paused),
            "resuming" => Some(Self::Resuming),
            "stopping" => Some(Self::Stopping),
            "ended" => Some(Self::Ended),
            _ => None,
        }
    }

    pub const fn is_alive(self) -> bool {
        !matches!(self, Self::Ended)
    }

    pub const fn holds_compute(self) -> bool {
        matches!(
            self,
            Self::Starting | Self::Running | Self::Pausing | Self::Resuming | Self::Stopping
        )
    }

    pub const fn holds_disk(self) -> bool {
        self.is_alive()
    }
}

/// Reason a sandbox ended (`SandboxEndReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxEndReason {
    Deleted,
    Timeout,
    OutOfMemory,
    Crashed,
    HelperRestart,
    Failed,
}

impl SandboxEndReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Deleted => "deleted",
            Self::Timeout => "timeout",
            Self::OutOfMemory => "out_of_memory",
            Self::Crashed => "crashed",
            Self::HelperRestart => "helper_restart",
            Self::Failed => "failed",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "deleted" => Some(Self::Deleted),
            "timeout" => Some(Self::Timeout),
            "out_of_memory" => Some(Self::OutOfMemory),
            "crashed" => Some(Self::Crashed),
            "helper_restart" => Some(Self::HelperRestart),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

/// Team record returned by `TeamStore`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamRecord {
    pub id: String,
    pub name: String,
    pub created_at: i64,
    pub limits: TeamLimits,
}

impl Serialize for TeamRecord {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut s = serializer.serialize_struct("TeamRecord", 4)?;
        s.serialize_field("id", &self.id)?;
        s.serialize_field("name", &self.name)?;
        s.serialize_field("createdAt", &iso_utc(self.created_at))?;
        s.serialize_field("limits", &self.limits)?;
        s.end()
    }
}

/// Sandbox record stored in `sandboxes`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxRecord {
    pub id: String,
    pub team: String,
    pub machine: String,
    pub state: SandboxState,
    pub template: String,
    pub vcpu: i64,
    pub ram_mb: i64,
    pub disk_mb: i64,
    pub created_at: i64,
    pub end_at: i64,
    pub ended_at: Option<i64>,
    pub ended_reason: Option<SandboxEndReason>,
}

impl SandboxRecord {
    pub const fn shape(&self) -> SandboxShape {
        SandboxShape::new(self.vcpu, self.ram_mb, self.disk_mb)
    }

    pub const fn is_alive(&self) -> bool {
        self.state.is_alive()
    }

    pub fn remaining_seconds(&self, now_secs: i64) -> i64 {
        (self.end_at - now_secs).max(0)
    }
}

impl Serialize for SandboxRecord {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut s = serializer.serialize_struct("SandboxRecord", 12)?;
        s.serialize_field("id", &self.id)?;
        s.serialize_field("team", &self.team)?;
        s.serialize_field("machine", &self.machine)?;
        s.serialize_field("state", self.state.as_str())?;
        s.serialize_field("template", &self.template)?;
        s.serialize_field("vcpu", &self.vcpu)?;
        s.serialize_field("ramMb", &self.ram_mb)?;
        s.serialize_field("diskMb", &self.disk_mb)?;
        s.serialize_field("createdAt", &iso_utc(self.created_at))?;
        s.serialize_field("endAt", &iso_utc(self.end_at))?;
        let ended_iso = self.ended_at.map(iso_utc);
        s.serialize_field("endedAt", &ended_iso)?;
        let reason_str = self.ended_reason.map(SandboxEndReason::as_str);
        s.serialize_field("endedReason", &reason_str)?;
        s.end()
    }
}

/// Parameters required to create a new sandbox row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewSandbox {
    pub id: String,
    pub team: String,
    pub machine: String,
    pub template: String,
    pub shape: SandboxShape,
    pub end_at: i64,
    pub state: SandboxState,
}

impl NewSandbox {
    pub fn new(
        id: impl Into<String>,
        team: impl Into<String>,
        machine: impl Into<String>,
        template: impl Into<String>,
        shape: SandboxShape,
        end_at: i64,
        state: SandboxState,
    ) -> Self {
        Self {
            id: id.into(),
            team: team.into(),
            machine: machine.into(),
            template: template.into(),
            shape,
            end_at,
            state,
        }
    }
}

/// Unified error type for sandbox store operations.
#[derive(Debug, thiserror::Error)]
pub enum SandboxStoreError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("unknown sandbox state: {0}")]
    UnknownState(String),
    #[error(transparent)]
    LimitRefused(#[from] TeamLimitRefusal),
    #[error("port {0} is outside 1..=65535")]
    InvalidPort(i64),
    #[error("port label already taken")]
    LabelTaken,
}
