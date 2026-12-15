//! Heartbeat push: the helper posts its facts to the parent's agent API on a
//! fixed cadence, so the panel sees the machine as online even before any
//! operator action.

use crate::darwin_stats::{read_cpu_brand, read_cpu_cores, read_total_ram_bytes};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::sync::OnceLock;
use std::time::Duration;

static SELF_BUILD: OnceLock<Option<String>> = OnceLock::new();

/// SHA-256 hex digest of the running helper binary (cached for the process lifetime).
pub fn self_build_sha256() -> Option<&'static str> {
    SELF_BUILD
        .get_or_init(|| {
            let exe = std::env::current_exe().ok()?;
            let bytes = std::fs::read(exe).ok()?;
            let digest = Sha256::digest(&bytes);
            Some(digest.iter().map(|b| format!("{b:02x}")).collect())
        })
        .as_deref()
}

/// Seconds between heartbeats (the panel flags a machine offline after ~45 s
/// of silence, so the cadence must stay well under that).
pub const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(15);

/// Builds the heartbeat body in the parent's strict `FactsReport` shape.
pub fn heartbeat_body(agent_port: u16) -> serde_json::Value {
    json!({
        "facts": {
            "os": "macos",
            "arch": std::env::consts::ARCH,
            "cpu_cores": read_cpu_cores(),
            "cpu_model": read_cpu_brand(),
            "ram_total_mb": read_total_ram_bytes() / (1024 * 1024),
            "disk_total_gb": 0,
            "free_ram_mb": 0,
            "free_disk_gb": 0,
            "gpu": [{"vendor": "Apple", "model": read_cpu_brand(), "architecture": "apple"}],
            "capabilities": {
                "vm": true,
                "container": true,
                "gpu_in_vm": false,
                "gpu_in_container": false,
                "cpu_models": [],
                "cpu_topology": false,
                "cpu_flags": [],
                "cpu_limit": false,
                "security": true,
            },
            "problems": [],
            "cpu_model": read_cpu_brand(),
        },
        "workloads": [],
        "agent_port": agent_port,
        "agent_version": env!("CARGO_PKG_VERSION"),
        "agent_build": self_build_sha256(),
    })
}

/// One heartbeat POST. Returns the HTTP status; `401/404` mean the parent
/// does not recognise this helper yet (enrollment pending) - the caller keeps
/// trying either way.
pub async fn push(client: &reqwest::Client, parent_url: &str, token: &str, agent_port: u16) -> u16 {
    match client
        .post(format!("{parent_url}/v1/agents/heartbeat"))
        .bearer_auth(token)
        .json(&heartbeat_body(agent_port))
        .timeout(Duration::from_secs(15))
        .send()
        .await
    {
        Ok(answer) => answer.status().as_u16(),
        Err(_) => 0,
    }
}

/// Runs the heartbeat loop until the process exits.
pub async fn spawn_loop(client: reqwest::Client, parent_url: String, token: String, agent_port: u16) {
    loop {
        push(&client, &parent_url, &token, agent_port).await;
        tokio::time::sleep(HEARTBEAT_INTERVAL).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interval_stays_under_panel_offline_threshold() {
        // The panel marks a machine offline after ~45 s of silence (15 s × 3).
        assert!(HEARTBEAT_INTERVAL.as_secs() < 45);
    }

    #[test]
    fn body_carries_the_strict_facts_fields() {
        let body = heartbeat_body(9101);
        let facts = &body["facts"];
        assert_eq!(facts["os"], "macos");
        assert!(facts["cpu_cores"].is_i64());
        assert!(facts["ram_total_mb"].is_i64());
        assert!(facts["gpu"].is_array());
        assert!(facts["problems"].is_array());
        assert_eq!(body["workloads"], serde_json::json!([]));
        assert_eq!(body["agent_port"], 9101);
    }
}
