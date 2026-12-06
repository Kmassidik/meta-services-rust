//! Output reply structs and overview machine descriptors for `SecurityStore`.

use serde::{Deserialize, Serialize};

use super::models::{SecurityBaseline, SecurityTime, BUCKET_MINUTES};

/// Input machine descriptor passed to `SecurityStore::overview` so overview works cleanly without `MachineStore` coupling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecurityWatchedMachine {
    pub id: String,
    pub serves_security: bool,
}

impl SecurityWatchedMachine {
    pub fn watched(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            serves_security: true,
        }
    }

    pub fn unwatched(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            serves_security: false,
        }
    }
}

/// Per-machine summary line in `SecurityOverviewReply` (`SecurityMachineLine`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct SecurityMachineLine {
    pub machine: String,
    pub reported: bool,
    pub last_reported: Option<String>,
    pub baseline: SecurityBaseline,
    pub failed: Option<i64>,
    pub blocked: Option<i64>,
}

impl SecurityMachineLine {
    pub fn not_watched(machine: impl Into<String>) -> Self {
        Self {
            machine: machine.into(),
            reported: false,
            last_reported: None,
            baseline: SecurityBaseline::unknown(),
            failed: None,
            blocked: None,
        }
    }
}

/// Candidate ban row before checking `until` against `now` (`SecurityBlockCandidate`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecurityBlockCandidate {
    pub machine: String,
    pub address: String,
    pub since: String,
    pub until: Option<String>,
    pub attempts: Option<i64>,
}

/// Active ban row in `SecurityOverviewReply` (`SecurityBlockedRow`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityBlockedRow {
    pub machine: String,
    pub address: String,
    pub since: String,
    pub until: Option<String>,
    pub attempts: Option<i64>,
}

/// Pure rule filtering `SecurityBlockCandidate`s whose ban is still active at `now_secs` (`SecurityBlocking.inForce`).
pub fn bans_in_force(
    candidates: &[SecurityBlockCandidate],
    now_secs: i64,
) -> Vec<SecurityBlockedRow> {
    candidates
        .iter()
        .filter(|c| still_blocked(c.until.as_deref(), now_secs))
        .map(|c| SecurityBlockedRow {
            machine: c.machine.clone(),
            address: c.address.clone(),
            since: c.since.clone(),
            until: c.until.clone(),
            attempts: c.attempts,
        })
        .collect()
}

fn still_blocked(until: Option<&str>, now_secs: i64) -> bool {
    let Some(until_text) = until else {
        return true;
    };
    let Some(end_secs) = SecurityTime::parse(until_text) else {
        return false;
    };
    end_secs > now_secs
}

/// Top user or IP row (`SecurityTopRow`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityTopRow {
    pub name: String,
    pub count: i64,
}

/// Daily failed-login row (`SecurityDailyRow`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityDailyRow {
    pub day: String,
    pub machine: String,
    pub failed: i64,
}

/// 10-minute bucket failed-login row (`SecurityBucketRow`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityBucketRow {
    pub start: String,
    pub machine: String,
    pub failed: i64,
}

/// Full response for `GET /api/security/overview` (`SecurityOverviewReply`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct SecurityOverviewReply {
    pub range: String,
    pub generated_at: String,
    pub machines: Vec<SecurityMachineLine>,
    pub blocked_now: Vec<SecurityBlockedRow>,
    pub top_users: Vec<SecurityTopRow>,
    pub top_addresses: Vec<SecurityTopRow>,
    pub daily: Vec<SecurityDailyRow>,
    pub buckets: Vec<SecurityBucketRow>,
    pub bucket_minutes: i64,
}

impl SecurityOverviewReply {
    pub const DEFAULT_BUCKET_MINUTES: i64 = BUCKET_MINUTES;
}

/// Single event row in `SecurityEventsReply` (`SecurityEventRow`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityEventRow {
    pub id: String,
    pub time: String,
    pub machine: String,
    #[serde(rename = "type")]
    pub event_type: String,
    pub user: Option<String>,
    pub address: Option<String>,
    pub detail: Option<String>,
    pub method: Option<String>,
    pub count: Option<i64>,
}

/// Paginated response for `GET /api/security/events` (`SecurityEventsReply`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct SecurityEventsReply {
    pub events: Vec<SecurityEventRow>,
    pub total: usize,
    pub page: usize,
    pub page_size: usize,
}
