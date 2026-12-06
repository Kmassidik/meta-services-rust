//! Machine online/busy/offline derivation and post-restart observation window.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Derived liveliness/activity state of a registered machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MachineState {
    Online,
    Busy,
    Offline,
}

impl MachineState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Online => "online",
            Self::Busy => "busy",
            Self::Offline => "offline",
        }
    }
}

/// Pure rules deriving `MachineState` and `state_pending` from heartbeat timestamps.
pub struct MachineStates;

impl MachineStates {
    pub const HEARTBEAT_SECONDS: i64 = 15;
    pub const MISSED_BEFORE_OFFLINE: i64 = 3;
    pub const OBSERVATION_SECONDS: i64 = 45;

    pub fn derive<S: AsRef<str>>(
        last_seen: Option<i64>,
        now: i64,
        workload_states: &[S],
    ) -> MachineState {
        let Some(seen) = last_seen else {
            return MachineState::Offline;
        };
        let silence = now - seen;
        if silence > Self::HEARTBEAT_SECONDS * Self::MISSED_BEFORE_OFFLINE {
            return MachineState::Offline;
        }
        let any_busy = workload_states
            .iter()
            .any(|s| matches!(s.as_ref(), "provisioning" | "deleting"));
        if any_busy {
            MachineState::Busy
        } else {
            MachineState::Online
        }
    }

    pub fn derive_dt<S: AsRef<str>>(
        last_seen: Option<DateTime<Utc>>,
        now: DateTime<Utc>,
        workload_states: &[S],
    ) -> MachineState {
        Self::derive(last_seen.map(|dt| dt.timestamp()), now.timestamp(), workload_states)
    }

    pub fn state_pending(
        last_seen: Option<i64>,
        now: i64,
        observing_since: i64,
        state: MachineState,
    ) -> bool {
        if state != MachineState::Offline {
            return false;
        }
        if now >= observing_since + Self::OBSERVATION_SECONDS {
            return false;
        }
        match last_seen {
            None => true,
            Some(seen) => seen < observing_since,
        }
    }

    pub fn state_pending_dt(
        last_seen: Option<DateTime<Utc>>,
        now: DateTime<Utc>,
        observing_since: DateTime<Utc>,
        state: MachineState,
    ) -> bool {
        Self::state_pending(
            last_seen.map(|dt| dt.timestamp()),
            now.timestamp(),
            observing_since.timestamp(),
            state,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn machine_state_boundaries() {
        let now = 1_000_000;
        let empty: [&str; 0] = [];
        assert_eq!(MachineStates::derive(None, now, &empty), MachineState::Offline);
        assert_eq!(MachineStates::derive(Some(now - 44), now, &empty), MachineState::Online);
        assert_eq!(MachineStates::derive(Some(now - 45), now, &empty), MachineState::Online);
        assert_eq!(MachineStates::derive(Some(now - 46), now, &empty), MachineState::Offline);
        assert_eq!(
            MachineStates::derive(Some(now), now, &["running", "provisioning"]),
            MachineState::Busy
        );
        assert_eq!(
            MachineStates::derive(Some(now), now, &["running", "stopped"]),
            MachineState::Online
        );
    }

    #[test]
    fn missing_and_pre_start_heartbeats_are_pending_within_observation_window() {
        let started = 1_800_000_000;
        let empty: [&str; 0] = [];
        for last_seen in [None, Some(started - 60)] {
            let state = MachineStates::derive(last_seen, started, &empty);
            assert_eq!(state, MachineState::Offline);
            assert!(MachineStates::state_pending(last_seen, started, started, state));
        }
    }

    #[test]
    fn recent_pre_start_and_current_heartbeats_are_online_and_not_pending() {
        let started = 1_800_000_000;
        let empty: [&str; 0] = [];
        let recent = Some(started - 1);
        let state = MachineStates::derive(recent, started, &empty);
        assert_eq!(state, MachineState::Online);
        assert!(!MachineStates::state_pending(recent, started, started, state));

        let current = Some(started + 1);
        let state_cur = MachineStates::derive(current, started + 2, &empty);
        assert_eq!(state_cur, MachineState::Online);
        assert!(!MachineStates::state_pending(current, started + 2, started, state_cur));
    }

    #[test]
    fn deadline_and_stale_current_heartbeat_confirm_offline() {
        let started = 1_800_000_000;
        let empty: [&str; 0] = [];
        let deadline = started + MachineStates::OBSERVATION_SECONDS;
        let state = MachineStates::derive(None, deadline, &empty);
        assert_eq!(state, MachineState::Offline);
        assert!(!MachineStates::state_pending(None, deadline, started, state));

        let last_seen = Some(started + 1);
        let later = started + MachineStates::OBSERVATION_SECONDS + 2;
        let stale = MachineStates::derive(last_seen, later, &empty);
        assert_eq!(stale, MachineState::Offline);
        assert!(!MachineStates::state_pending(last_seen, later, started, stale));
    }
}
