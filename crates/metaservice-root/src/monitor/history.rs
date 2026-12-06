//! In-memory 10s ring buffer of machine readings (`RootCore/Monitor/StatsHistory.swift`, `HistoryService.swift`).
//!
//! Capacity: 360 points per machine, up to 256 machines, FNV-1a stagger, skips `measuring: true`.

use super::shared_readings::SharedReadings;
use super::stats_parse::{CpuBreakdown, GpuStats, MachineStats, NetworkStats};
use ms_core::Clock;
use parking_lot::Mutex;
use root_store::MachineStore;
use serde::Serialize;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;

pub const MAX_HISTORY_POINTS: usize = 360;
pub const MAX_HISTORY_MACHINES: usize = 256;
pub const DEFAULT_HISTORY_INTERVAL_SECS: i64 = 10;
const FNV_OFFSET_BASIS: u64 = 14_695_981_039_346_656_037;
const FNV_PRIME: u64 = 1_099_511_628_211;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HistoryGpu {
    pub index: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub utilization_percent: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_used_bytes: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature_celsius: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub power_watts: Option<f64>,
}

impl HistoryGpu {
    fn has_numbers(&self) -> bool {
        self.utilization_percent.is_some()
            || self.memory_used_bytes.is_some()
            || self.temperature_celsius.is_some()
            || self.power_watts.is_some()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HistoryPoint {
    pub t: i64,
    pub cpu_percent: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_breakdown: Option<CpuBreakdown>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub load: Option<[f64; 3]>,
    pub mem_used: i64,
    pub mem_cached: i64,
    pub mem_total: i64,
    pub swap_used: i64,
    pub swap_total: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disk_read: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disk_write: Option<f64>,
    pub net_in_bps: Option<f64>,
    pub net_out_bps: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub net_drops: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub processes_count: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub power_watts: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_power_watts: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpu_power_watts: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ane_power_watts: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_core_voltage: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_core_current: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_watts: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpus: Option<Vec<HistoryGpu>>,
}

impl HistoryPoint {
    pub fn from_stats(stats: &MachineStats, epoch_secs: i64) -> Option<Self> {
        if stats.measuring {
            return None;
        }
        let cpu_percent = stats.cpu.total_percent?;
        let (net_in_bps, net_out_bps) = preferred_net_speeds(&stats.network);
        let load = match (stats.cpu.load.one, stats.cpu.load.five, stats.cpu.load.fifteen) {
            (Some(a), Some(b), Some(c)) => Some([a, b, c]),
            _ => None,
        };
        let net_drops = match (stats.network.drops_in_total, stats.network.drops_out_total) {
            (None, None) => None,
            (a, b) => Some(a.unwrap_or(0) + b.unwrap_or(0)),
        };
        Some(Self {
            t: epoch_secs,
            cpu_percent,
            cpu_breakdown: stats.cpu.breakdown.clone(),
            load,
            mem_used: stats.memory.used_bytes,
            mem_cached: stats.memory.cached_bytes,
            mem_total: stats.memory.total_bytes,
            swap_used: stats.memory.swap_used_bytes,
            swap_total: stats.memory.swap_total_bytes,
            disk_read: stats.disk_io.as_ref().map(|d| d.read_bytes_per_second),
            disk_write: stats.disk_io.as_ref().map(|d| d.write_bytes_per_second),
            net_in_bps,
            net_out_bps,
            net_drops,
            processes_count: stats.process_count,
            power_watts: stats.power_watts,
            cpu_power_watts: stats.cpu_power_watts,
            gpu_power_watts: stats.gpu_power_watts,
            ane_power_watts: stats.ane_power_watts,
            cpu_core_voltage: stats.cpu_core_voltage,
            cpu_core_current: stats.cpu_core_current,
            input_watts: stats.input_watts,
            gpus: gpu_series(stats.gpus.as_deref()),
        })
    }
}

pub fn preferred_net_speeds(network: &NetworkStats) -> (Option<f64>, Option<f64>) {
    match (network.primary_received_bytes_per_second, network.primary_sent_bytes_per_second) {
        (Some(r), Some(s)) => (Some(r), Some(s)),
        _ => (network.received_bytes_per_second, network.sent_bytes_per_second),
    }
}

fn gpu_series(gpus: Option<&[GpuStats]>) -> Option<Vec<HistoryGpu>> {
    let list: Vec<HistoryGpu> = gpus?
        .iter()
        .enumerate()
        .map(|(index, g)| HistoryGpu {
            index,
            utilization_percent: g.utilization_percent,
            memory_used_bytes: g.memory_used_bytes,
            temperature_celsius: g.temperature_celsius,
            power_watts: g.power_watts,
        })
        .filter(HistoryGpu::has_numbers)
        .collect();
    (!list.is_empty()).then_some(list)
}

/// Deterministic FNV-1a stagger offset in milliseconds within `[0, interval_ms)`.
pub fn stagger_offset_ms(machine_id: &str, interval_secs: i64) -> u64 {
    let interval_ms = (interval_secs.max(1) as u64) * 1000;
    let mut hash = FNV_OFFSET_BASIS;
    for byte in machine_id.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash % interval_ms
}

#[derive(Debug, Clone, Serialize)]
pub struct HistoryReply {
    pub interval_seconds: i64,
    pub points: Vec<HistoryPoint>,
}

#[derive(Clone)]
pub struct StatsHistory {
    interval_secs: i64,
    rings: Arc<Mutex<HashMap<String, VecDeque<HistoryPoint>>>>,
}

impl StatsHistory {
    pub fn new(interval_secs: i64) -> Self {
        Self {
            interval_secs: interval_secs.max(1),
            rings: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn interval_secs(&self) -> i64 {
        self.interval_secs
    }

    pub fn record(&self, machine_id: &str, point: HistoryPoint) {
        let mut rings = self.rings.lock();
        if !rings.contains_key(machine_id) && rings.len() >= MAX_HISTORY_MACHINES {
            return;
        }
        let ring = rings.entry(machine_id.to_owned()).or_insert_with(|| VecDeque::with_capacity(MAX_HISTORY_POINTS));
        if ring.len() >= MAX_HISTORY_POINTS {
            ring.pop_front();
        }
        ring.push_back(point);
    }

    pub fn points(&self, machine_id: &str, limit: usize) -> Vec<HistoryPoint> {
        let rings = self.rings.lock();
        let Some(ring) = rings.get(machine_id) else {
            return Vec::new();
        };
        let take = limit.min(MAX_HISTORY_POINTS);
        let skip = ring.len().saturating_sub(take);
        ring.iter().skip(skip).cloned().collect()
    }

    pub fn reply(&self, machine_id: &str, limit: usize) -> HistoryReply {
        HistoryReply {
            interval_seconds: self.interval_secs,
            points: self.points(machine_id, limit),
        }
    }

    pub fn spawn_sampler(
        self,
        machines: MachineStore,
        readings: SharedReadings,
        clock: Arc<dyn Clock>,
        net_collector: super::net_usage::NetUsageCollector,
    ) {
        let interval = Duration::from_secs(self.interval_secs as u64);
        tokio::spawn(async move {
            loop {
                let now = clock.now_secs();
                let list = machines.list(now).unwrap_or_default();
                for m in list {
                    if m.state == "offline" {
                        continue;
                    }
                    let id = m.id.clone();
                    let readings = readings.clone();
                    let history = self.clone();
                    let net = net_collector.clone();
                    let clock = clock.clone();
                    let delay = Duration::from_millis(stagger_offset_ms(&id, self.interval_secs));
                    tokio::spawn(async move {
                        tokio::time::sleep(delay).await;
                        let reading = readings.fetch_fresh(&id, false).await;
                        let Some(stats) = reading.stats else { return };
                        let ts = clock.now_secs();
                        net.observe(&id, &stats.network, ts, history.interval_secs());
                        if let Some(point) = HistoryPoint::from_stats(&stats, ts) {
                            history.record(&id, point);
                        }
                    });
                }
                tokio::time::sleep(interval).await;
            }
        });
    }
}
