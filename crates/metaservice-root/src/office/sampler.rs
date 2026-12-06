//! Office SNMP bandwidth sampler and query service (`Root/Office/OfficeBandwidth*.swift`).
//!
//! Never leaks community string or raw router errors — fixed error phrases only.

use super::snmp_v2c::{counter_delta_bytes, SnmpError, MAX_GAP_INTERVALS};
use super::udp_transport::{OfficeCounterPair, UdpSnmpTransport};
use ms_core::Clock;
use parking_lot::Mutex;
use root_core::IPv4;
use root_store::telemetry_store::{
    NetUsageDay, NetUsageFigures, NetUsageRange, OfficeMinute, OfficeMinuteStore,
    OFFICE_UTC_OFFSET_MINUTES, SECONDS_PER_MINUTE,
};
use serde::Serialize;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const DEFAULT_INTERVAL_SECS: i64 = 60;
pub const MIN_INTERVAL_SECS: i64 = 10;
pub const MAX_INTERVAL_SECS: i64 = 600;
pub const MAX_WAN_INDEXES: usize = 8;
pub const OFFICE_PRUNE_INTERVAL: Duration = Duration::from_secs(3600);

pub const PHRASE_WAITING: &str = "Waiting for the first reading";
pub const PHRASE_NOT_CONFIGURED: &str = "SNMP is not configured";
pub const PHRASE_OK: &str = "The router answered";
pub const PHRASE_TIMEOUT: &str = "The router did not answer (check SNMP and the community)";
pub const PHRASE_REFUSED: &str = "The router refused the request";
pub const PHRASE_UNEXPECTED: &str = "Unexpected answer from the router";

pub fn error_phrase(error: &SnmpError) -> &'static str {
    match error {
        SnmpError::Timeout => PHRASE_TIMEOUT,
        SnmpError::AgentError(_) => PHRASE_REFUSED,
        SnmpError::Malformed | SnmpError::Transport => PHRASE_UNEXPECTED,
    }
}

#[derive(Debug, Clone)]
pub struct OfficeSnmpTarget {
    pub host: String,
    pub community: String,
    pub wan_indexes: Vec<u32>,
    pub interval_seconds: i64,
}

impl OfficeSnmpTarget {
    pub fn from_env() -> Option<Self> {
        let host = std::env::var("OFFICE_SNMP_HOST").ok()?;
        let community = std::env::var("OFFICE_SNMP_COMMUNITY").ok()?;
        let raw_indexes = std::env::var("OFFICE_SNMP_WAN_INDEXES").ok()?;
        if !IPv4::is_valid(&host) || community.is_empty() {
            return None;
        }
        let mut wan_indexes = Vec::new();
        for part in raw_indexes.split(',') {
            let Ok(idx) = part.trim().parse::<u32>() else { continue };
            if idx > 0 && !wan_indexes.contains(&idx) && wan_indexes.len() < MAX_WAN_INDEXES {
                wan_indexes.push(idx);
            }
        }
        if wan_indexes.is_empty() {
            return None;
        }
        let interval_seconds = std::env::var("OFFICE_SNMP_INTERVAL_SECONDS")
            .ok()
            .and_then(|v| v.parse::<i64>().ok())
            .filter(|&v| (MIN_INTERVAL_SECS..=MAX_INTERVAL_SECS).contains(&v))
            .unwrap_or(DEFAULT_INTERVAL_SECS);
        Some(Self { host, community, wan_indexes, interval_seconds })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OfficeState {
    NotConfigured,
    Ok,
    Failed,
}

#[derive(Debug, Clone, Serialize)]
pub struct OfficeInterface {
    pub index: i64,
    pub name: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OfficeWanUsage {
    pub index: i64,
    pub name: String,
    pub in_bytes: f64,
    pub out_bytes: f64,
    pub in_peak_bps: f64,
    pub out_peak_bps: f64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OfficeTotal {
    pub in_bytes: f64,
    pub out_bytes: f64,
    pub in_peak_bps: f64,
    pub out_peak_bps: f64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OfficeUsageReply {
    pub configured: bool,
    pub state: OfficeState,
    pub detail: &'static str,
    pub last_ok_at: Option<i64>,
    pub interfaces: Vec<OfficeInterface>,
    pub range: &'static str,
    pub since: i64,
    pub wans: Vec<OfficeWanUsage>,
    pub total: OfficeTotal,
}

#[derive(Debug, Clone, Serialize)]
pub struct OfficeDailyReply {
    pub days: Vec<NetUsageDay>,
}

#[derive(Debug, Clone, Serialize)]
pub struct OfficeInterfacesReply {
    pub configured: bool,
    pub interfaces: Vec<OfficeInterface>,
}

struct SamplerState {
    status_state: OfficeState,
    status_detail: &'static str,
    last_ok_at: Option<i64>,
    interfaces: Vec<OfficeInterface>,
    prev_counters: HashMap<u32, (i64, OfficeCounterPair)>,
}

#[derive(Clone)]
pub struct OfficeBandwidthService {
    target: Option<OfficeSnmpTarget>,
    store: OfficeMinuteStore,
    transport: UdpSnmpTransport,
    clock: Arc<dyn Clock>,
    state: Arc<Mutex<SamplerState>>,
}

impl OfficeBandwidthService {
    pub fn new(target: Option<OfficeSnmpTarget>, store: OfficeMinuteStore, clock: Arc<dyn Clock>) -> Self {
        let (status_state, status_detail) = if target.is_some() {
            (OfficeState::Failed, PHRASE_WAITING)
        } else {
            (OfficeState::NotConfigured, PHRASE_NOT_CONFIGURED)
        };
        Self {
            target,
            store,
            transport: UdpSnmpTransport::default(),
            clock,
            state: Arc::new(Mutex::new(SamplerState {
                status_state,
                status_detail,
                last_ok_at: None,
                interfaces: Vec::new(),
                prev_counters: HashMap::new(),
            })),
        }
    }

    pub fn usage(&self, range: NetUsageRange) -> Result<OfficeUsageReply, String> {
        let now = self.clock.now_secs();
        let since = range.start_secs(now, OFFICE_UTC_OFFSET_MINUTES);
        let guard = self.state.lock();
        let names: HashMap<i64, String> = guard.interfaces.iter().map(|i| (i.index, i.name.clone())).collect();
        let configured = self.target.is_some();
        let indexes: Vec<i64> = self
            .target
            .as_ref()
            .map(|t| t.wan_indexes.iter().map(|&i| i64::from(i)).collect())
            .unwrap_or_default();
        let mut wans = Vec::with_capacity(indexes.len());
        let mut total = OfficeTotal { in_bytes: 0.0, out_bytes: 0.0, in_peak_bps: 0.0, out_peak_bps: 0.0 };
        for idx in indexes {
            let fig: NetUsageFigures = self
                .store
                .usage_for_range(idx, range, now)
                .map_err(|e| e.to_string())?;
            total.in_bytes += fig.in_bytes;
            total.out_bytes += fig.out_bytes;
            total.in_peak_bps += fig.in_peak_bps;
            total.out_peak_bps += fig.out_peak_bps;
            wans.push(OfficeWanUsage {
                index: idx,
                name: names.get(&idx).cloned().unwrap_or_default(),
                in_bytes: fig.in_bytes,
                out_bytes: fig.out_bytes,
                in_peak_bps: fig.in_peak_bps,
                out_peak_bps: fig.out_peak_bps,
            });
        }
        Ok(OfficeUsageReply {
            configured,
            state: guard.status_state,
            detail: guard.status_detail,
            last_ok_at: guard.last_ok_at,
            interfaces: guard.interfaces.clone(),
            range: range.as_str(),
            since,
            wans,
            total,
        })
    }

    pub fn daily(&self, days: usize) -> Result<OfficeDailyReply, String> {
        let list = self
            .store
            .daily(days as i64, self.clock.now_secs())
            .map_err(|e| e.to_string())?;
        Ok(OfficeDailyReply { days: list })
    }

    pub async fn interfaces(&self) -> OfficeInterfacesReply {
        let Some(target) = &self.target else {
            return OfficeInterfacesReply { configured: false, interfaces: Vec::new() };
        };
        let walked = self
            .transport
            .walk_interfaces(&target.host, &target.community)
            .await
            .unwrap_or_default();
        let list: Vec<OfficeInterface> = walked
            .into_iter()
            .map(|(index, name)| OfficeInterface { index, name })
            .collect();
        self.state.lock().interfaces = list.clone();
        OfficeInterfacesReply { configured: true, interfaces: list }
    }

    pub async fn poll_once(&self) {
        let Some(target) = &self.target else { return };
        let now = self.clock.now_secs();
        let max_gap = target.interval_seconds * MAX_GAP_INTERVALS;
        let mut minutes = Vec::new();
        let mut last_err: Option<SnmpError> = None;
        let mut any_ok = false;

        for &idx in &target.wan_indexes {
            match self.transport.read_wan_counters(&target.host, &target.community, idx).await {
                Ok(pair) => {
                    any_ok = true;
                    let prev = self.state.lock().prev_counters.insert(idx, (now, pair));
                    if let Some(minute) = build_office_minute(idx, now, max_gap, prev, pair) {
                        minutes.push(minute);
                    }
                }
                Err(err) => last_err = Some(err),
            }
        }
        if !minutes.is_empty() {
            let _ = self.store.record(&minutes);
        }
        let mut guard = self.state.lock();
        if any_ok {
            guard.status_state = OfficeState::Ok;
            guard.status_detail = PHRASE_OK;
            guard.last_ok_at = Some(now);
        } else if let Some(err) = last_err {
            guard.status_state = OfficeState::Failed;
            guard.status_detail = error_phrase(&err);
        }
    }

    pub fn spawn_sampler(self) {
        let Some(target) = self.target.clone() else { return };
        let interval = Duration::from_secs(target.interval_seconds.max(1) as u64);
        tokio::spawn(async move {
            let mut last_prune = Instant::now();
            let _ = self.interfaces().await;
            loop {
                self.poll_once().await;
                if last_prune.elapsed() >= OFFICE_PRUNE_INTERVAL {
                    let _ = self.store.prune_30d(self.clock.now_secs());
                    last_prune = Instant::now();
                }
                tokio::time::sleep(interval).await;
            }
        });
    }
}

fn build_office_minute(
    idx: u32,
    now: i64,
    max_gap: i64,
    prev: Option<(i64, OfficeCounterPair)>,
    pair: OfficeCounterPair,
) -> Option<OfficeMinute> {
    let (prev_ts, prev_pair) = prev?;
    let dt = now - prev_ts;
    if dt <= 0 || dt > max_gap {
        return None;
    }
    let in_b = counter_delta_bytes(Some(prev_pair.in_counter), pair.in_counter)?;
    let out_b = counter_delta_bytes(Some(prev_pair.out_counter), pair.out_counter)?;
    let minute = now.div_euclid(SECONDS_PER_MINUTE);
    let dt_f = dt as f64;
    Some(OfficeMinute::new(
        i64::from(idx),
        minute,
        in_b as f64,
        out_b as f64,
        (in_b as f64) / dt_f,
        (out_b as f64) / dt_f,
        1,
    ))
}
