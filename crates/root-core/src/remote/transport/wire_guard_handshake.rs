//! Reads the output of `wg show <interface> latest-handshakes` (public key, tab, unix time, 0 when none).
//! A machine is "connected" when its last handshake is recent.

use super::transport::TransportState;
use std::collections::HashMap;

pub struct WireGuardHandshake;

impl WireGuardHandshake {
    pub const FRESH_SECONDS: f64 = 180.0;

    pub fn parse(output: &str) -> HashMap<String, f64> {
        let mut times = HashMap::new();
        for line in output.split(|c| matches!(c, '\n' | '\r' | '\u{0B}' | '\u{0C}' | '\u{85}' | '\u{2028}' | '\u{2029}')) {
            let parts: Vec<&str> = line.split(|c| c == '\t' || c == ' ').filter(|p| !p.is_empty()).collect();
            if parts.len() != 2 {
                continue;
            }
            let Ok(seconds) = parts[1].parse::<f64>() else { continue };
            if seconds > 0.0 && seconds.is_finite() {
                times.insert(parts[0].to_string(), seconds);
            }
        }
        times
    }

    pub fn state(public_key: &str, handshakes: &HashMap<String, f64>, now: f64) -> TransportState {
        let Some(&last) = handshakes.get(public_key) else {
            return TransportState::Offline { reason: "no handshake yet".into() };
        };
        if now - last > Self::FRESH_SECONDS {
            return TransportState::Offline { reason: "last handshake too old".into() };
        }
        TransportState::Connected { since: last }
    }
}
