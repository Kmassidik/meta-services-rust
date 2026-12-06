//! Progress steps (`InstallStep`, `InstallState`) for remote machine installation.

use serde::{Deserialize, Serialize};

/// Execution state of a single remote installation step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InstallState {
    Pending,
    Running,
    Done,
    Failed,
}

/// One step in a remote helper installation progress report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallStep {
    pub id: String,
    pub label: String,
    pub state: InstallState,
    pub detail: Option<String>,
}

impl InstallStep {
    pub fn new(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            state: InstallState::Pending,
            detail: None,
        }
    }

    pub fn with_state(
        id: impl Into<String>,
        label: impl Into<String>,
        state: InstallState,
        detail: Option<String>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            state,
            detail,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_step_defaults_to_pending_and_serializes_lowercase_state() {
        let step = InstallStep::new("copy", "Copy helper");
        assert_eq!(step.state, InstallState::Pending);
        assert_eq!(step.detail, None);
        let json = serde_json::to_value(&step).unwrap();
        assert_eq!(json["state"], "pending");
    }
}
