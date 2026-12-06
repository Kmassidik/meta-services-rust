//! Helper health latency prober (`Root/Monitor/LatencyProber.swift`, `LatencyService.swift`).
//!
//! 10s concurrent `GET /v1/health` with 3s timeout, persisted to `LatencyStore`, hourly 7d prune.

use crate::agent_client::{AgentCall, AgentClient};
use ms_core::Clock;
use root_store::telemetry_store::{LatencyRange, LatencySample, LatencySeries, LatencyStore};
use root_store::MachineStore;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const LATENCY_PROBE_INTERVAL: Duration = Duration::from_secs(10);
pub const LATENCY_PROBE_TIMEOUT: Duration = Duration::from_secs(3);
pub const LATENCY_PRUNE_INTERVAL: Duration = Duration::from_secs(3600);
const MAX_HEALTH_BYTES: usize = 8 * 1024;

#[derive(Clone)]
pub struct LatencyService {
    machines: MachineStore,
    store: LatencyStore,
    client: AgentClient,
    clock: Arc<dyn Clock>,
}

impl LatencyService {
    pub fn new(
        machines: MachineStore,
        store: LatencyStore,
        client: AgentClient,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self { machines, store, client, clock }
    }

    pub fn series(&self, machine_id: &str, range: LatencyRange) -> Result<Option<LatencySeries>, String> {
        let now = self.clock.now_secs();
        if self.machines.get(machine_id, now).is_err() {
            return Ok(None);
        }
        let data = self
            .store
            .series(machine_id, range, now)
            .map_err(|e| e.to_string())?;
        Ok(Some(data))
    }

    pub async fn probe_once(&self) {
        let now = self.clock.now_secs();
        let list = self.machines.list(now).unwrap_or_default();
        let mut handles = Vec::new();
        for m in list {
            if m.state == "offline" {
                continue;
            }
            let client = self.client.clone();
            let id = m.id.clone();
            handles.push(tokio::spawn(async move {
                let start = Instant::now();
                let call = AgentCall {
                    timeout: Some(LATENCY_PROBE_TIMEOUT),
                    max_bytes: Some(MAX_HEALTH_BYTES),
                    ..AgentCall::default()
                };
                let ok = matches!(client.call(&id, "GET", "/v1/health", call).await, Ok(r) if r.status == 200);
                let millis = ok.then(|| start.elapsed().as_millis() as i64);
                LatencySample::new(id, now, millis)
            }));
        }
        let mut samples = Vec::with_capacity(handles.len());
        for handle in handles {
            if let Ok(sample) = handle.await {
                samples.push(sample);
            }
        }
        if !samples.is_empty() {
            let _ = self.store.record_batch(&samples);
        }
    }

    pub fn spawn_prober(self) {
        tokio::spawn(async move {
            let mut last_prune = Instant::now();
            loop {
                self.probe_once().await;
                if last_prune.elapsed() >= LATENCY_PRUNE_INTERVAL {
                    let _ = self.store.prune_7d(self.clock.now_secs());
                    last_prune = Instant::now();
                }
                tokio::time::sleep(LATENCY_PROBE_INTERVAL).await;
            }
        });
    }
}
