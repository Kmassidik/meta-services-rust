//! 30-day per-machine network usage collector and query service (`Root/Monitor/NetUsage*.swift`).
//!
//! UTC+7 (`OFFICE_UTC_OFFSET_MINUTES = 420`), flushes every 60s, hourly 30d prune, prefers primary NIC.

use super::history::preferred_net_speeds;
use super::stats_parse::NetworkStats;
use ms_core::Clock;
use parking_lot::Mutex;
use root_store::telemetry_store::{
    NetMinute, NetMinuteStore, NetSeriesPoint, NetSeriesRange, NetUsageDay, NetUsageFigures,
    NetUsageRange, OFFICE_UTC_OFFSET_MINUTES, SECONDS_PER_MINUTE,
};
use root_store::MachineStore;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const NET_FLUSH_INTERVAL: Duration = Duration::from_secs(60);
pub const NET_PRUNE_INTERVAL: Duration = Duration::from_secs(3600);
pub const DEFAULT_USAGE_DAYS: usize = 30;

#[derive(Debug, Clone, Serialize)]
pub struct NetSeriesReply {
    pub range: &'static str,
    pub points: Vec<NetSeriesPoint>,
}

#[derive(Debug, Clone, Serialize)]
pub struct NetUsageMachineRow {
    pub machine_id: String,
    pub name: String,
    pub in_bytes: f64,
    pub out_bytes: f64,
    pub in_peak_bps: f64,
    pub out_peak_bps: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct NetUsageReply {
    pub range: &'static str,
    pub offset_minutes: i64,
    pub total: NetUsageFigures,
    pub machines: Vec<NetUsageMachineRow>,
}

#[derive(Debug, Clone, Serialize)]
pub struct NetUsageDailyReply {
    pub days: usize,
    pub offset_minutes: i64,
    pub series: Vec<NetUsageDay>,
}

#[derive(Clone)]
pub struct NetUsageCollector {
    machines: MachineStore,
    store: NetMinuteStore,
    clock: Arc<dyn Clock>,
    pending: Arc<Mutex<HashMap<(String, i64), NetMinute>>>,
}

impl NetUsageCollector {
    pub fn new(machines: MachineStore, store: NetMinuteStore, clock: Arc<dyn Clock>) -> Self {
        Self {
            machines,
            store,
            clock,
            pending: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn observe(&self, machine_id: &str, network: &NetworkStats, epoch_secs: i64, interval_secs: i64) {
        let (Some(in_bps), Some(out_bps)) = preferred_net_speeds(network) else {
            return;
        };
        let dt = interval_secs.max(1) as f64;
        let minute = epoch_secs.div_euclid(SECONDS_PER_MINUTE);
        let mut pending = self.pending.lock();
        let entry = pending
            .entry((machine_id.to_owned(), minute))
            .or_insert_with(|| NetMinute::new(machine_id, minute, 0.0, 0.0, 0.0, 0.0, 0));
        entry.in_bytes += in_bps * dt;
        entry.out_bytes += out_bps * dt;
        entry.in_peak_bps = entry.in_peak_bps.max(in_bps);
        entry.out_peak_bps = entry.out_peak_bps.max(out_bps);
        entry.samples += 1;
    }

    pub fn flush(&self) {
        let batch: Vec<NetMinute> = {
            let mut pending = self.pending.lock();
            if pending.is_empty() {
                return;
            }
            pending.drain().map(|(_, v)| v).collect()
        };
        let _ = self.store.record(&batch);
    }

    pub fn spawn_flusher(self) {
        tokio::spawn(async move {
            let mut last_prune = Instant::now();
            loop {
                tokio::time::sleep(NET_FLUSH_INTERVAL).await;
                self.flush();
                if last_prune.elapsed() >= NET_PRUNE_INTERVAL {
                    let _ = self.store.prune_30d(self.clock.now_secs());
                    last_prune = Instant::now();
                }
            }
        });
    }

    pub fn machine_series(&self, machine_id: &str, range: NetSeriesRange) -> Result<Option<NetSeriesReply>, String> {
        let now = self.clock.now_secs();
        if self.machines.get(machine_id, now).is_err() {
            return Ok(None);
        }
        let points = self
            .store
            .machine_series(machine_id, range, now)
            .map_err(|e| e.to_string())?;
        Ok(Some(NetSeriesReply { range: range.as_str(), points }))
    }

    pub fn usage(&self, range: NetUsageRange) -> Result<NetUsageReply, String> {
        let now = self.clock.now_secs();
        let list = self.machines.list(now).unwrap_or_default();
        let mut total = NetUsageFigures::default();
        let mut rows = Vec::with_capacity(list.len());
        for m in list {
            let fig = self
                .store
                .usage_for_range(&m.id, range, now)
                .map_err(|e| e.to_string())?;
            total.in_bytes += fig.in_bytes;
            total.out_bytes += fig.out_bytes;
            total.in_peak_bps = total.in_peak_bps.max(fig.in_peak_bps);
            total.out_peak_bps = total.out_peak_bps.max(fig.out_peak_bps);
            rows.push(NetUsageMachineRow {
                machine_id: m.id,
                name: m.name,
                in_bytes: fig.in_bytes,
                out_bytes: fig.out_bytes,
                in_peak_bps: fig.in_peak_bps,
                out_peak_bps: fig.out_peak_bps,
            });
        }
        rows.sort_by(|a, b| (b.in_bytes + b.out_bytes).total_cmp(&(a.in_bytes + a.out_bytes)));
        Ok(NetUsageReply {
            range: range.as_str(),
            offset_minutes: OFFICE_UTC_OFFSET_MINUTES,
            total,
            machines: rows,
        })
    }

    pub fn daily(&self, days: usize) -> Result<NetUsageDailyReply, String> {
        let series = self
            .store
            .daily(None, days as i64, self.clock.now_secs())
            .map_err(|e| e.to_string())?;
        Ok(NetUsageDailyReply {
            days,
            offset_minutes: OFFICE_UTC_OFFSET_MINUTES,
            series,
        })
    }
}
