//! Coalesces and caches live `/v1/stats` readings (`RootCore/Monitor/SharedReadings.swift`).
//!
//! 1.5s cache window, 30s idle eviction, `processes=1` satisfies `processes=0` (with processes stripped).

use super::stats_parse::{parse_machine_stats, MachineStats, MAX_STATS_BYTES};
use crate::agent_client::{AgentCall, AgentClient};
use ms_core::Clock;
use parking_lot::Mutex;
use root_store::MachineStore;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Notify;

pub const STATS_CACHE_TTL: Duration = Duration::from_millis(1500);
pub const STATS_IDLE_EVICT: Duration = Duration::from_secs(30);
pub const STATS_FETCH_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadingKind {
    Fresh,
    OldHelper,
    Unreachable,
}

#[derive(Debug, Clone)]
pub struct StatsReading {
    pub kind: ReadingKind,
    pub fetched_at: Option<i64>,
    pub stats: Option<MachineStats>,
    pub includes_processes: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct StatsReply {
    pub state: &'static str,
    pub last_seen: Option<String>,
    pub fetched_at: Option<String>,
    pub stats: Option<MachineStats>,
}

struct CacheEntry {
    reading: StatsReading,
    stored_at: Instant,
    last_used: Instant,
}

#[derive(Default)]
struct CacheState {
    entries: HashMap<String, CacheEntry>,
    in_flight: HashMap<String, Arc<Notify>>,
}

#[derive(Clone)]
pub struct SharedReadings {
    machines: MachineStore,
    client: AgentClient,
    clock: Arc<dyn Clock>,
    state: Arc<Mutex<CacheState>>,
}

impl SharedReadings {
    pub fn new(machines: MachineStore, client: AgentClient, clock: Arc<dyn Clock>) -> Self {
        Self { machines, client, clock, state: Arc::new(Mutex::new(CacheState::default())) }
    }

    pub async fn reply(&self, machine_id: &str, processes: bool) -> Result<StatsReply, bool> {
        let Ok(machine) = self.machines.get(machine_id, self.clock.now_secs()) else {
            return Err(false);
        };
        if machine.state == "offline" {
            return Ok(StatsReply {
                state: "offline",
                last_seen: machine.last_seen,
                fetched_at: None,
                stats: None,
            });
        }
        let reading = self.get_or_fetch(machine_id, processes).await;
        let state = match reading.kind {
            ReadingKind::Fresh => "online",
            ReadingKind::OldHelper => "old_helper",
            ReadingKind::Unreachable => "offline",
        };
        Ok(StatsReply {
            state,
            last_seen: machine.last_seen,
            fetched_at: reading.fetched_at.map(iso_utc),
            stats: strip_if_needed(reading.stats, processes),
        })
    }

    pub async fn fetch_fresh(&self, machine_id: &str, processes: bool) -> StatsReading {
        self.get_or_fetch(machine_id, processes).await
    }

    async fn get_or_fetch(&self, machine_id: &str, processes: bool) -> StatsReading {
        loop {
            let waiter = {
                let mut guard = self.state.lock();
                let now = Instant::now();
                guard.entries.retain(|_, e| now.duration_since(e.last_used) <= STATS_IDLE_EVICT);
                if let Some(cached) = usable_entry(&mut guard.entries, machine_id, processes, now) {
                    return cached;
                }
                if let Some(notify) = guard.in_flight.get(machine_id) {
                    Some(notify.clone())
                } else {
                    guard.in_flight.insert(machine_id.to_owned(), Arc::new(Notify::new()));
                    None
                }
            };
            if let Some(notify) = waiter {
                notify.notified().await;
                continue;
            }
            let reading = self.fetch_from_helper(machine_id, processes).await;
            let notify = {
                let mut guard = self.state.lock();
                let now = Instant::now();
                guard.entries.insert(
                    machine_id.to_owned(),
                    CacheEntry { reading: reading.clone(), stored_at: now, last_used: now },
                );
                guard.in_flight.remove(machine_id)
            };
            if let Some(n) = notify {
                n.notify_waiters();
            }
            return reading;
        }
    }

    async fn fetch_from_helper(&self, machine_id: &str, processes: bool) -> StatsReading {
        let path = if processes { "/v1/stats?processes=1" } else { "/v1/stats?processes=0" };
        let call = AgentCall {
            timeout: Some(STATS_FETCH_TIMEOUT),
            max_bytes: Some(MAX_STATS_BYTES),
            ..AgentCall::default()
        };
        let Ok(reply) = self.client.call(machine_id, "GET", path, call).await else {
            return unreachable_reading(processes);
        };
        if reply.status == 404 {
            return StatsReading {
                kind: ReadingKind::OldHelper,
                fetched_at: None,
                stats: None,
                includes_processes: processes,
            };
        }
        if reply.status != 200 {
            return unreachable_reading(processes);
        }
        let Ok(stats) = parse_machine_stats(&reply.data) else {
            return unreachable_reading(processes);
        };
        StatsReading {
            kind: ReadingKind::Fresh,
            fetched_at: Some(self.clock.now_secs()),
            stats: Some(stats),
            includes_processes: processes,
        }
    }
}

fn usable_entry(
    entries: &mut HashMap<String, CacheEntry>,
    machine_id: &str,
    processes: bool,
    now: Instant,
) -> Option<StatsReading> {
    let entry = entries.get_mut(machine_id)?;
    let fresh = now.duration_since(entry.stored_at) <= STATS_CACHE_TTL;
    let satisfies = !processes || entry.reading.includes_processes;
    if !fresh || !satisfies {
        return None;
    }
    entry.last_used = now;
    Some(entry.reading.clone())
}

fn unreachable_reading(processes: bool) -> StatsReading {
    StatsReading {
        kind: ReadingKind::Unreachable,
        fetched_at: None,
        stats: None,
        includes_processes: processes,
    }
}

fn strip_if_needed(stats: Option<MachineStats>, processes: bool) -> Option<MachineStats> {
    let mut s = stats?;
    if !processes {
        s.processes.clear();
    }
    Some(s)
}

pub fn iso_utc(epoch_secs: i64) -> String {
    chrono::DateTime::from_timestamp(epoch_secs, 0)
        .map(|dt| dt.format("%Y-%m-%dT%H:%M:%SZ").to_string())
        .unwrap_or_default()
}
