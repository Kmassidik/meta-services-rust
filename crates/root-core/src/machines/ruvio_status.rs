//! Ruvio chat bundle status (`RuvioStatus`, `RuvioState`, `BundleCommandKind`) on a machine.

use serde::{Deserialize, Serialize};

/// Current Ruvio chat service status on a machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RuvioState {
    Unavailable,
    Off,
    On,
    Outdated,
    Installing,
    Removing,
}

/// In-flight or historical chat bundle command kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BundleCommandKind {
    #[serde(rename = "bundle_install")]
    Install,
    #[serde(rename = "bundle_uninstall")]
    Uninstall,
}

impl BundleCommandKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Install => "bundle_install",
            Self::Uninstall => "bundle_uninstall",
        }
    }

    pub fn from_str_opt(raw: &str) -> Option<Self> {
        match raw {
            "bundle_install" => Some(Self::Install),
            "bundle_uninstall" => Some(Self::Uninstall),
            _ => None,
        }
    }
}

/// Ruvio status summary sent to the panel (`installed` and `pinned` serialize as `null` when absent).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuvioStatus {
    pub installed: Option<String>,
    pub pinned: Option<String>,
    pub state: RuvioState,
}

impl RuvioStatus {
    pub fn make(
        installed: Option<String>,
        pinned: Option<String>,
        going: Option<BundleCommandKind>,
    ) -> Self {
        let state = derive_ruvio_state(installed.as_deref(), pinned.as_deref(), going);
        Self {
            installed,
            pinned,
            state,
        }
    }
}

fn derive_ruvio_state(
    installed: Option<&str>,
    pinned: Option<&str>,
    going: Option<BundleCommandKind>,
) -> RuvioState {
    match going {
        Some(BundleCommandKind::Install) => return RuvioState::Installing,
        Some(BundleCommandKind::Uninstall) => return RuvioState::Removing,
        None => {}
    }
    let Some(inst) = installed else {
        return if pinned.is_none() {
            RuvioState::Unavailable
        } else {
            RuvioState::Off
        };
    };
    let Some(pin) = pinned else {
        return RuvioState::On;
    };
    if inst == pin {
        RuvioState::On
    } else {
        RuvioState::Outdated
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ruvio_state_follows_installed_and_pinned() {
        assert_eq!(RuvioStatus::make(None, None, None).state, RuvioState::Unavailable);
        assert_eq!(
            RuvioStatus::make(None, Some("0.4.0".into()), None).state,
            RuvioState::Off
        );
        assert_eq!(
            RuvioStatus::make(Some("0.4.0".into()), Some("0.4.0".into()), None).state,
            RuvioState::On
        );
        assert_eq!(
            RuvioStatus::make(Some("0.3.0".into()), Some("0.4.0".into()), None).state,
            RuvioState::Outdated
        );
        assert_eq!(
            RuvioStatus::make(Some("0.3.0".into()), None, None).state,
            RuvioState::On
        );
    }

    #[test]
    fn going_command_wins_and_nulls_are_serialized() {
        assert_eq!(
            RuvioStatus::make(None, Some("0.4.0".into()), Some(BundleCommandKind::Install)).state,
            RuvioState::Installing
        );
        assert_eq!(
            RuvioStatus::make(
                Some("0.4.0".into()),
                Some("0.4.0".into()),
                Some(BundleCommandKind::Uninstall)
            )
            .state,
            RuvioState::Removing
        );
        let json = serde_json::to_value(RuvioStatus::make(None, None, None)).expect("json");
        assert!(json["installed"].is_null());
        assert!(json["pinned"].is_null());
        assert_eq!(json["state"], "unavailable");
    }
}
