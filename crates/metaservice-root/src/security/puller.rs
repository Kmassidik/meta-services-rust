//! Security event puller and query service (`Root/Security/SecurityService.swift`, `SecurityPuller.swift`).
//!
//! 60s poll `GET /v1/security/events?limit=500&after=<cursor>`, up to 5 pages, atomic `SecurityStore`
//! record + `SecurityNotifierStore` alerting for user `"luca"`, startup + 6h 90d/8d prune.

use crate::agent_client::{AgentCall, AgentClient};
use ms_core::Clock;
use root_store::security_store::{
    SecurityBaseline, SecurityEventType, SecurityEventsReply, SecurityHelperEvent,
    SecurityNotifierStore, SecurityOverviewReply, SecurityPull, SecurityQuery, SecurityRange,
    SecurityStore, SecurityTime, SecurityWatchedMachine, RETENTION_EVERY_SECONDS,
    SECURITY_HOURLY_THRESHOLD,
};
use root_store::MachineStore;
use serde::Deserialize;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const SECURITY_POLL_LIMIT: usize = 500;
pub const SECURITY_MAX_PAGES: usize = 5;
pub const SECURITY_PULL_TIMEOUT: Duration = Duration::from_secs(10);
pub const SECURITY_BAN_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_EVENTS_BYTES: usize = 2 * 1024 * 1024;
const MAX_BAN_BYTES: usize = 16 * 1024;

#[derive(Debug, Deserialize)]
struct RawHelperEvent {
    #[serde(default)]
    time: String,
    #[serde(rename = "type", default)]
    event_type: String,
    #[serde(default)]
    user: Option<String>,
    #[serde(default)]
    address: Option<String>,
    #[serde(default)]
    method: Option<String>,
    #[serde(default)]
    count: Option<i64>,
    #[serde(default)]
    until: Option<String>,
    #[serde(default)]
    detail: Option<String>,
}

#[derive(Debug, Deserialize)]
struct HelperEventsEnvelope {
    #[serde(default)]
    baseline: Option<SecurityBaseline>,
    #[serde(default)]
    events: Vec<RawHelperEvent>,
    #[serde(default)]
    cursor: String,
    #[serde(default)]
    reset: bool,
    #[serde(default)]
    has_more: bool,
}

#[derive(Clone)]
pub struct SecurityService {
    machines: MachineStore,
    store: SecurityStore,
    notifier: SecurityNotifierStore,
    client: AgentClient,
    clock: Arc<dyn Clock>,
    poll_seconds: i64,
}

impl SecurityService {
    pub fn new(
        machines: MachineStore,
        store: SecurityStore,
        notifier: SecurityNotifierStore,
        client: AgentClient,
        clock: Arc<dyn Clock>,
        poll_seconds: i64,
    ) -> Self {
        Self {
            machines,
            store,
            notifier,
            client,
            clock,
            poll_seconds: poll_seconds.max(5),
        }
    }

    pub fn store(&self) -> &SecurityStore {
        &self.store
    }

    pub fn overview(&self, range: SecurityRange) -> Result<SecurityOverviewReply, String> {
        let now = self.clock.now_secs();
        let watched: Vec<SecurityWatchedMachine> = self
            .machines
            .list(now)
            .unwrap_or_default()
            .into_iter()
            .map(|m| {
                if m.capabilities.as_ref().is_some_and(|c| c.security) {
                    SecurityWatchedMachine::watched(m.id)
                } else {
                    SecurityWatchedMachine::unwatched(m.id)
                }
            })
            .collect();
        self.store
            .overview(range, &watched, now)
            .map_err(|e| e.to_string())
    }

    pub fn events(&self, query: &SecurityQuery) -> Result<SecurityEventsReply, String> {
        self.store
            .events_page(query, self.clock.now_secs())
            .map_err(|e| e.to_string())
    }

    pub async fn ban_status(&self, machine: &str, address: &str) -> Option<String> {
        let encoded = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("address", address)
            .finish();
        let path = format!("/v1/security/ban-status?{encoded}");
        let call = AgentCall {
            timeout: Some(SECURITY_BAN_TIMEOUT),
            max_bytes: Some(MAX_BAN_BYTES),
            ..AgentCall::default()
        };
        let reply = self.client.call(machine, "GET", &path, call).await.ok()?;
        if reply.status != 200 {
            return None;
        }
        let json = reply.json?;
        let banned = json.get("banned").and_then(|v| v.as_bool())?;
        Some(if banned { "banned".to_owned() } else { "not_banned".to_owned() })
    }

    pub async fn pull_machine(&self, machine_id: &str) {
        let mut cursor = self.store.cursor(machine_id).ok().flatten().unwrap_or_default();
        for _ in 0..SECURITY_MAX_PAGES {
            let mut path = format!("/v1/security/events?limit={SECURITY_POLL_LIMIT}");
            if !cursor.is_empty() {
                let encoded = url::form_urlencoded::Serializer::new(String::new())
                    .append_pair("after", &cursor)
                    .finish();
                path.push('&');
                path.push_str(&encoded);
            }
            let call = AgentCall {
                timeout: Some(SECURITY_PULL_TIMEOUT),
                max_bytes: Some(MAX_EVENTS_BYTES),
                ..AgentCall::default()
            };
            let Ok(reply) = self.client.call(machine_id, "GET", &path, call).await else {
                break;
            };
            if reply.status != 200 {
                break;
            }
            let Ok(env) = serde_json::from_slice::<HelperEventsEnvelope>(&reply.data) else {
                break;
            };
            let now = self.clock.now_secs();
            let received = env.events.len();
            let mut events = Vec::with_capacity(received);
            for raw in env.events {
                if let Some(ev) = parse_raw_event(raw, now) {
                    events.push(ev);
                }
            }
            let dropped = received.saturating_sub(events.len());
            let failed_count: i64 = events
                .iter()
                .filter(|e| e.event_type == SecurityEventType::FailedLogin)
                .map(|e| e.count)
                .sum();
            let pull = SecurityPull {
                cursor: env.cursor.clone(),
                reset: env.reset,
                events,
                baseline: env.baseline.unwrap_or_else(SecurityBaseline::unknown),
                received,
                dropped,
            };
            let _ = self.store.record_page(&pull, machine_id, now);
            let _ = self.notifier.evaluate_and_send(
                machine_id,
                &pull.events,
                failed_count >= SECURITY_HOURLY_THRESHOLD,
                now,
            );
            if !env.has_more || env.cursor.is_empty() || env.cursor == cursor {
                break;
            }
            cursor = env.cursor;
        }
    }

    pub async fn poll_once(&self) {
        let now = self.clock.now_secs();
        let list = self.machines.list(now).unwrap_or_default();
        for m in list {
            if !m.capabilities.as_ref().is_some_and(|c| c.security) || m.state == "offline" {
                continue;
            }
            self.pull_machine(&m.id).await;
        }
    }

    pub fn spawn_puller(self) {
        let interval = Duration::from_secs(self.poll_seconds as u64);
        let prune_every = Duration::from_secs(RETENTION_EVERY_SECONDS as u64);
        tokio::spawn(async move {
            let _ = self.store.prune(self.clock.now_secs());
            let mut last_prune = Instant::now();
            loop {
                self.poll_once().await;
                if last_prune.elapsed() >= prune_every {
                    let _ = self.store.prune(self.clock.now_secs());
                    last_prune = Instant::now();
                }
                tokio::time::sleep(interval).await;
            }
        });
    }
}

fn parse_raw_event(raw: RawHelperEvent, now_secs: i64) -> Option<SecurityHelperEvent> {
    let time = SecurityTime::normalized(&raw.time, now_secs)?;
    let event_type = SecurityEventType::parse(&raw.event_type)?;
    let until = raw.until.as_deref().and_then(SecurityTime::parse);
    Some(SecurityHelperEvent {
        time,
        event_type,
        user: raw.user.filter(|s| !s.is_empty()),
        address: raw.address.filter(|s| !s.is_empty()),
        method: raw.method.filter(|s| !s.is_empty()),
        count: raw.count.unwrap_or(1).max(1),
        until,
        detail: raw.detail.filter(|s| !s.is_empty()),
    })
}
