//! How long the parent waits before it tries a dropped tunnel again: quickly the first times,
//! then less and less often, never more than a minute.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TunnelState {
    Connecting,
    Connected,
    Disconnected,
}

impl TunnelState {
    pub fn raw_value(&self) -> &'static str {
        match self {
            TunnelState::Connecting => "connecting",
            TunnelState::Connected => "connected",
            TunnelState::Disconnected => "disconnected",
        }
    }
}

pub struct TunnelBackoff;

impl TunnelBackoff {
    pub const DELAYS: [f64; 6] = [1.0, 2.0, 5.0, 10.0, 30.0, 60.0];

    pub fn delay_after_failures(failures: i64) -> f64 {
        let index = failures.clamp(1, Self::DELAYS.len() as i64) - 1;
        Self::DELAYS[index as usize]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wait_grows_with_every_failure_and_stops_at_a_minute() {
        let waits: Vec<f64> = (1..=8).map(TunnelBackoff::delay_after_failures).collect();
        assert_eq!(waits, vec![1.0, 2.0, 5.0, 10.0, 30.0, 60.0, 60.0, 60.0]);
    }

    #[test]
    fn no_failure_yet_still_waits_the_first_delay() {
        assert_eq!(TunnelBackoff::delay_after_failures(0), 1.0);
        assert_eq!(TunnelBackoff::delay_after_failures(-3), 1.0);
    }

    #[test]
    fn the_wait_never_shrinks() {
        let waits: Vec<f64> = (1..=20).map(TunnelBackoff::delay_after_failures).collect();
        let mut sorted = waits.clone();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
        assert_eq!(waits, sorted);
        assert!(waits.iter().cloned().fold(0.0, f64::max) <= 60.0);
    }
}
