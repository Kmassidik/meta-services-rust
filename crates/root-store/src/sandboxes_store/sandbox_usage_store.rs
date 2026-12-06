//! `SandboxUsageStore`: immutable finished-run ledger (`sandbox_usage`).

use parking_lot::Mutex;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

use super::models::{iso_utc, SandboxShape, SandboxStoreError};

/// Seconds per UTC day (`86_400`).
const SECONDS_PER_DAY: i64 = 86_400;

/// Totals for a single run or summed window (`SandboxUsageTotals`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SandboxUsageTotals {
    pub seconds: i64,
    pub vcpu_seconds: i64,
    pub ram_mb_seconds: i64,
}

impl SandboxUsageTotals {
    pub const fn new(seconds: i64, vcpu_seconds: i64, ram_mb_seconds: i64) -> Self {
        Self {
            seconds,
            vcpu_seconds,
            ram_mb_seconds,
        }
    }

    /// Pure usage calculation (`SandboxUsageMath.totals`): whole seconds, clamped at zero.
    pub fn from_run(started_at: i64, ended_at: i64, shape: SandboxShape) -> Self {
        let seconds = (ended_at - started_at).max(0);
        Self {
            seconds,
            vcpu_seconds: seconds.saturating_mul(shape.vcpu),
            ram_mb_seconds: seconds.saturating_mul(shape.ram_mb),
        }
    }
}

/// One finished run row in `sandbox_usage` (`SandboxUsageRow`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxUsageRow {
    pub team: String,
    pub sandbox: String,
    pub started_at: i64,
    pub ended_at: i64,
    pub totals: SandboxUsageTotals,
}

impl Serialize for SandboxUsageRow {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut s = serializer.serialize_struct("SandboxUsageRow", 7)?;
        s.serialize_field("team", &self.team)?;
        s.serialize_field("sandbox", &self.sandbox)?;
        s.serialize_field("startedAt", &iso_utc(self.started_at))?;
        s.serialize_field("endedAt", &iso_utc(self.ended_at))?;
        s.serialize_field("seconds", &self.totals.seconds)?;
        s.serialize_field("vcpuSeconds", &self.totals.vcpu_seconds)?;
        s.serialize_field("ramMbSeconds", &self.totals.ram_mb_seconds)?;
        s.end()
    }
}

/// Aggregated usage per team in a time window (`TeamUsageTotals`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamUsageTotals {
    pub team: String,
    pub sandboxes: i64,
    pub totals: SandboxUsageTotals,
}

/// Daily usage bucket (`daily_usage`), grouped by UTC day (or shifted by `offset_minutes`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DailySandboxUsage {
    /// Epoch seconds at the start of the day.
    pub day_start: i64,
    pub sandboxes: i64,
    pub totals: SandboxUsageTotals,
}

/// SQLite store for the `sandbox_usage` ledger (`SandboxUsageStore.swift`).
#[derive(Clone)]
pub struct SandboxUsageStore {
    conn: Arc<Mutex<Connection>>,
}

impl SandboxUsageStore {
    /// Maximum rows returned by `list` or `totals_by_team`.
    pub const MAX_LIST: usize = 1_000;

    /// Wraps a shared SQLite connection (`root.sqlite3`).
    pub fn from_conn(conn: Arc<Mutex<Connection>>) -> Self {
        Self { conn }
    }

    /// Alias for `from_conn`.
    pub fn new(conn: Arc<Mutex<Connection>>) -> Self {
        Self::from_conn(conn)
    }

    /// Records one finished sandbox run in `sandbox_usage`.
    pub fn record(
        &self,
        team: &str,
        sandbox: &str,
        started_at: i64,
        ended_at: i64,
        shape: SandboxShape,
    ) -> Result<SandboxUsageRow, SandboxStoreError> {
        let totals = SandboxUsageTotals::from_run(started_at, ended_at, shape);
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO sandbox_usage (team, sandbox, started_at, ended_at, seconds, vcpu_seconds, ram_mb_seconds)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                team,
                sandbox,
                started_at,
                ended_at,
                totals.seconds,
                totals.vcpu_seconds,
                totals.ram_mb_seconds,
            ],
        )?;
        Ok(SandboxUsageRow {
            team: team.to_string(),
            sandbox: sandbox.to_string(),
            started_at,
            ended_at,
            totals,
        })
    }

    /// Lists a team's finished runs newest first (`ORDER BY ended_at DESC, id DESC LIMIT ?`).
    pub fn list(
        &self,
        team: &str,
        limit: usize,
    ) -> Result<Vec<SandboxUsageRow>, SandboxStoreError> {
        let size = limit.clamp(1, Self::MAX_LIST) as i64;
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT team, sandbox, started_at, ended_at, seconds, vcpu_seconds, ram_mb_seconds
             FROM sandbox_usage WHERE team = ?1 ORDER BY ended_at DESC, id DESC LIMIT ?2",
        )?;
        let rows = stmt
            .query_map(params![team, size], |row| {
                Ok(SandboxUsageRow {
                    team: row.get("team")?,
                    sandbox: row.get("sandbox")?,
                    started_at: row.get("started_at")?,
                    ended_at: row.get("ended_at")?,
                    totals: SandboxUsageTotals {
                        seconds: row.get("seconds")?,
                        vcpu_seconds: row.get("vcpu_seconds")?,
                        ram_mb_seconds: row.get("ram_mb_seconds")?,
                    },
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Sums a team's usage across `[from_secs, to_secs]` inclusive.
    pub fn totals(
        &self,
        team: &str,
        from_secs: i64,
        to_secs: i64,
    ) -> Result<SandboxUsageTotals, SandboxStoreError> {
        let conn = self.conn.lock();
        let totals = conn.query_row(
            "SELECT COALESCE(SUM(seconds), 0), COALESCE(SUM(vcpu_seconds), 0), COALESCE(SUM(ram_mb_seconds), 0)
             FROM sandbox_usage WHERE team = ?1 AND ended_at >= ?2 AND ended_at <= ?3",
            params![team, from_secs, to_secs],
            |row| {
                Ok(SandboxUsageTotals {
                    seconds: row.get(0)?,
                    vcpu_seconds: row.get(1)?,
                    ram_mb_seconds: row.get(2)?,
                })
            },
        )?;
        Ok(totals)
    }

    /// Sums all-time usage for `team`.
    pub fn all_totals(&self, team: &str) -> Result<SandboxUsageTotals, SandboxStoreError> {
        self.totals(team, i64::MIN / 2, i64::MAX / 2)
    }

    /// Sums usage per team across `[from_secs, to_secs]` inclusive, ordered by `SUM(seconds) DESC, team`.
    pub fn totals_by_team(
        &self,
        from_secs: i64,
        to_secs: i64,
        limit: usize,
    ) -> Result<Vec<TeamUsageTotals>, SandboxStoreError> {
        let size = limit.clamp(1, Self::MAX_LIST) as i64;
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT team, COUNT(*) AS sandboxes, COALESCE(SUM(seconds), 0) AS seconds,
                    COALESCE(SUM(vcpu_seconds), 0) AS vcpu_seconds, COALESCE(SUM(ram_mb_seconds), 0) AS ram_mb_seconds
             FROM sandbox_usage WHERE ended_at >= ?1 AND ended_at <= ?2
             GROUP BY team ORDER BY SUM(seconds) DESC, team LIMIT ?3",
        )?;
        let rows = stmt
            .query_map(params![from_secs, to_secs, size], |row| {
                Ok(TeamUsageTotals {
                    team: row.get("team")?,
                    sandboxes: row.get("sandboxes")?,
                    totals: SandboxUsageTotals {
                        seconds: row.get("seconds")?,
                        vcpu_seconds: row.get("vcpu_seconds")?,
                        ram_mb_seconds: row.get("ram_mb_seconds")?,
                    },
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Aggregates finished runs per day (`ended_at` bucketed by `offset_minutes`, e.g. `0` for UTC or `420` for UTC+7),
    /// optionally filtered to one `team`, oldest day first.
    pub fn daily_usage(
        &self,
        team: Option<&str>,
        from_secs: i64,
        to_secs: i64,
        offset_minutes: i64,
    ) -> Result<Vec<DailySandboxUsage>, SandboxStoreError> {
        let offset_secs = offset_minutes * 60;
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT (ended_at + ?1) / ?2 AS day, COUNT(*) AS sandboxes,
                    COALESCE(SUM(seconds), 0) AS seconds,
                    COALESCE(SUM(vcpu_seconds), 0) AS vcpu_seconds,
                    COALESCE(SUM(ram_mb_seconds), 0) AS ram_mb_seconds
             FROM sandbox_usage
             WHERE ended_at >= ?3 AND ended_at <= ?4 AND (?5 IS NULL OR team = ?5)
             GROUP BY day ORDER BY day ASC",
        )?;
        let rows = stmt
            .query_map(
                params![offset_secs, SECONDS_PER_DAY, from_secs, to_secs, team],
                |row| {
                    let day_index: i64 = row.get("day")?;
                    Ok(DailySandboxUsage {
                        day_start: day_index * SECONDS_PER_DAY - offset_secs,
                        sandboxes: row.get("sandboxes")?,
                        totals: SandboxUsageTotals {
                            seconds: row.get("seconds")?,
                            vcpu_seconds: row.get("vcpu_seconds")?,
                            ram_mb_seconds: row.get("ram_mb_seconds")?,
                        },
                    })
                },
            )?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}
