//! Heartbeat push: the helper posts its facts to the parent's agent API on a
//! fixed cadence, so the panel sees the machine as online even before any
//! operator action.

use crate::darwin_stats::{collect_stats, read_cpu_brand, read_cpu_cores, read_total_ram_bytes};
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

/// Reads `(total_gb, free_gb)` for `/` via `/bin/df -k /`, clamped to `(>=1, >=0)`.
fn read_root_disk_gb() -> (i64, i64) {
    let Ok(out) = std::process::Command::new("/bin/df").args(["-k", "/"]).output() else {
        return (1, 0);
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let Some(line) = text.lines().nth(1) else {
        return (1, 0);
    };
    let cols: Vec<&str> = line.split_whitespace().collect();
    let total_kb: i64 = cols.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
    let avail_kb: i64 = cols.get(3).and_then(|s| s.parse().ok()).unwrap_or(0);
    ((total_kb / (1024 * 1024)).max(1), (avail_kb / (1024 * 1024)).max(0))
}

/// Builds the heartbeat body in the parent's strict `FactsReport` shape.
pub fn heartbeat_body(agent_port: u16) -> serde_json::Value {
    let stats = collect_stats();
    let cpu_cores = (read_cpu_cores() as i64).max(1);
    let ram_total_mb = ((read_total_ram_bytes() / (1024 * 1024)) as i64).max(1);
    let available_ram_bytes = stats.memory.total_bytes.saturating_sub(stats.memory.used_bytes);
    let free_ram_mb = (available_ram_bytes / (1024 * 1024)) as i64;
    let (disk_total_gb, free_disk_gb) = read_root_disk_gb();
    json!({
        "facts": {
            "os": "macos",
            "arch": std::env::consts::ARCH,
            "cpu_cores": cpu_cores,
            "cpu_model": read_cpu_brand(),
            "ram_total_mb": ram_total_mb,
            "disk_total_gb": disk_total_gb,
            "free_ram_mb": free_ram_mb,
            "free_disk_gb": free_disk_gb,
            "gpu": [{"vendor": "Apple", "model": read_cpu_brand(), "architecture": "apple", "uses_system_memory": true}],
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
            "agent_version": env!("CARGO_PKG_VERSION"),
            "agent_build": self_build_sha256(),
        },
        "workloads": [],
        "agent_port": agent_port,
    })
}

/// One heartbeat POST. Returns the HTTP status and logs non-2xx rejections to stderr.
pub async fn push(client: &reqwest::Client, parent_url: &str, token: &str, agent_port: u16) -> u16 {
    let body = match tokio::time::timeout(
        Duration::from_secs(5),
        tokio::task::spawn_blocking(move || heartbeat_body(agent_port)),
    )
    .await
    {
        Ok(Ok(v)) => v,
        _ => {
            eprintln!("metaservice-agent: heartbeat facts timed out");
            return 0;
        }
    };
    match client
        .post(format!("{parent_url}/v1/agents/heartbeat"))
        .bearer_auth(token)
        .json(&body)
        .timeout(Duration::from_secs(15))
        .send()
        .await
    {
        Ok(answer) => {
            let status = answer.status().as_u16();
            if !(200..300).contains(&status) {
                let text = answer.text().await.unwrap_or_default();
                eprintln!("metaservice-agent: heartbeat rejected (HTTP {status}): {text}");
            }
            status
        }
        Err(err) => {
            eprintln!("metaservice-agent: heartbeat error: {err}");
            0
        }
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
