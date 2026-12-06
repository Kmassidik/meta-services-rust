//! `LatencyStore`: helper health probe latency samples (`latency_samples`).

use parking_lot::Mutex;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

use super::models::{
    in_immediate_tx, LatencyRange, TelemetryStoreError, LATENCY_KEEP_DAYS, SECONDS_PER_DAY,
};

/// Percent multiplier (`100.0`).
const PERCENT_SCALE: f64 = 100.0;

/// Single probe sample (`LatencySample`). `millis` is `None` on timeout or connection failure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LatencySample {
    pub machine_id: String,
    pub at: i64,
    pub millis: Option<i64>,
}

impl LatencySample {
    pub fn new(machine_id: impl Into<String>, at: i64, millis: Option<i64>) -> Self {
        Self {
            machine_id: machine_id.into(),
            at,
            millis,
        }
    }
}

/// Chart point (`LatencyPoint`). `ms` is `None` when every probe in the bucket failed.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LatencyPoint {
    pub t: i64,
    pub ms: Option<f64>,
}

impl LatencyPoint {
    pub const fn new(t: i64, ms: Option<f64>) -> Self {
        Self { t, ms }
    }
}

/// Window summary statistics (`LatencySummary`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LatencySummary {
    pub count: i64,
    pub failed: i64,
    pub average_ms: Option<f64>,
    pub max_ms: Option<i64>,
    pub last_ms: Option<i64>,
    pub percent_failed: f64,
}

impl LatencySummary {
    pub fn make(
        count: i64,
        failed: i64,
        average_ms: Option<f64>,
        max_ms: Option<i64>,
        last_ms: Option<i64>,
    ) -> Self {
        let percent_failed = if count <= 0 {
            0.0
        } else {
            (failed as f64) * PERCENT_SCALE / (count as f64)
        };
        Self {
            count,
            failed,
            average_ms,
            max_ms,
            last_ms,
            percent_failed,
        }
    }
}

/// Full series response (`LatencyReply`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LatencySeries {
    pub range: String,
    pub interval_seconds: i64,
    pub summary: LatencySummary,
    pub points: Vec<LatencyPoint>,
}

/// SQLite store for the `latency_samples` table (`LatencyStore.swift`).
#[derive(Clone)]
pub struct LatencyStore {
    conn: Arc<Mutex<Connection>>,
}

impl LatencyStore {
    /// Wraps a shared SQLite connection (`root.sqlite3`).
    pub fn from_conn(conn: Arc<Mutex<Connection>>) -> Self {
        Self { conn }
    }

    /// Alias for `from_conn`.
    pub fn new(conn: Arc<Mutex<Connection>>) -> Self {
        Self::from_conn(conn)
    }

    /// Inserts or replaces a batch of latency samples inside `BEGIN IMMEDIATE` (`record_batch` / `record`).
    pub fn record_batch(&self, samples: &[LatencySample]) -> Result<(), TelemetryStoreError> {
        let guard = self.conn.lock();
        in_immediate_tx(&guard, |conn| {
            let mut stmt = conn.prepare_cached(
                "INSERT OR REPLACE INTO latency_samples (machine_id, at, millis) VALUES (?1, ?2, ?3)",
            )?;
            for sample in samples {
                stmt.execute(params![sample.machine_id, sample.at, sample.millis])?;
            }
            Ok(())
        })
    }

    /// Alias matching Swift `record`.
    pub fn record(&self, samples: &[LatencySample]) -> Result<(), TelemetryStoreError> {
        self.record_batch(samples)
    }

    /// Reads raw samples for `machine_id` at or after `since_secs`, keeping the newest `10_000` ordered oldest first.
    pub fn samples(
        &self,
        machine_id: &str,
        since_secs: i64,
    ) -> Result<Vec<LatencySample>, TelemetryStoreError> {
        let conn = self.conn.lock();
        query_raw_samples(&conn, machine_id, since_secs)
    }

    /// Computes window summary statistics over all rows at or after `since_secs`.
    pub fn summary(
        &self,
        machine_id: &str,
        since_secs: i64,
    ) -> Result<LatencySummary, TelemetryStoreError> {
        let conn = self.conn.lock();
        query_summary(&conn, machine_id, since_secs)
    }

    /// Returns the `millis` of the newest sample for `machine_id` (`None` if newest probe failed or no samples).
    pub fn last_millis(&self, machine_id: &str) -> Result<Option<i64>, TelemetryStoreError> {
        let conn = self.conn.lock();
        query_last_millis(&conn, machine_id).map_err(TelemetryStoreError::from)
    }

    /// Computes AVG buckets of width `bucket_seconds` from `since_secs`, keeping newest `limit` reversed to oldest-first.
    pub fn buckets(
        &self,
        machine_id: &str,
        since_secs: i64,
        bucket_seconds: i64,
        limit: usize,
    ) -> Result<Vec<LatencyPoint>, TelemetryStoreError> {
        let conn = self.conn.lock();
        query_buckets(&conn, machine_id, since_secs, bucket_seconds, limit)
    }

    /// Builds the full `LatencySeries` for `range` (`1h` raw `LIMIT 10000`, `24h` 90s AVG, `7d` 660s AVG `LIMIT 1000` reversed).
    pub fn series(
        &self,
        machine_id: &str,
        range: LatencyRange,
        now_secs: i64,
    ) -> Result<LatencySeries, TelemetryStoreError> {
        let since_secs = now_secs - range.window_seconds();
        let conn = self.conn.lock();
        let summary = query_summary(&conn, machine_id, since_secs)?;
        let points = match range {
            LatencyRange::Hour => {
                let raw = query_raw_samples(&conn, machine_id, since_secs)?;
                group_hour_points(&raw, LatencyRange::INTERVAL_SECONDS, LatencyRange::MAX_POINTS)
            }
            LatencyRange::Day | LatencyRange::Week => query_buckets(
                &conn,
                machine_id,
                since_secs,
                range.bucket_seconds(),
                LatencyRange::MAX_POINTS,
            )?,
        };
        Ok(LatencySeries {
            range: range.as_str().to_string(),
            interval_seconds: LatencyRange::INTERVAL_SECONDS,
            summary,
            points,
        })
    }

    /// Deletes all samples strictly older than `cutoff_epoch_secs` across all machines.
    pub fn prune_older_than(&self, cutoff_epoch_secs: i64) -> Result<usize, TelemetryStoreError> {
        let conn = self.conn.lock();
        let deleted = conn.execute(
            "DELETE FROM latency_samples WHERE at < ?1",
            params![cutoff_epoch_secs],
        )?;
        Ok(deleted)
    }

    /// Convenience 7-day retention prune relative to `now_secs`.
    pub fn prune_7d(&self, now_secs: i64) -> Result<usize, TelemetryStoreError> {
        self.prune_older_than(now_secs - LATENCY_KEEP_DAYS * SECONDS_PER_DAY)
    }
}

fn group_hour_points(
    samples: &[LatencySample],
    bucket_seconds: i64,
    max_points: usize,
) -> Vec<LatencyPoint> {
    let mut map: std::collections::BTreeMap<i64, (i64, i64)> = std::collections::BTreeMap::new();
    for sample in samples {
        let slot = (sample.at / bucket_seconds) * bucket_seconds;
        let entry = map.entry(slot).or_insert((0, 0));
        if let Some(ms) = sample.millis {
            entry.0 += ms;
            entry.1 += 1;
        }
    }
    let all_points: Vec<LatencyPoint> = map
        .into_iter()
        .map(|(slot, (sum, count))| {
            let avg = if count > 0 {
                Some((sum as f64) / (count as f64))
            } else {
                None
            };
            LatencyPoint::new(slot, avg)
        })
        .collect();
    let skip = all_points.len().saturating_sub(max_points);
    all_points.into_iter().skip(skip).collect()
}

fn query_raw_samples(
    conn: &Connection,
    machine_id: &str,
    since_secs: i64,
) -> Result<Vec<LatencySample>, TelemetryStoreError> {
    let mut stmt = conn.prepare(
        "SELECT machine_id, at, millis FROM (
           SELECT machine_id, at, millis FROM latency_samples
           WHERE machine_id = ?1 AND at >= ?2 ORDER BY at DESC LIMIT ?3
         ) ORDER BY at ASC",
    )?;
    let rows = stmt
        .query_map(
            params![
                machine_id,
                since_secs,
                LatencyRange::MAX_SAMPLES_PER_READ as i64
            ],
            |row| {
                Ok(LatencySample {
                    machine_id: row.get(0)?,
                    at: row.get(1)?,
                    millis: row.get(2)?,
                })
            },
        )?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn query_summary(
    conn: &Connection,
    machine_id: &str,
    since_secs: i64,
) -> Result<LatencySummary, TelemetryStoreError> {
    let (count, failed, avg_ms, max_ms): (i64, i64, Option<f64>, Option<i64>) = conn.query_row(
        "SELECT
           COUNT(*),
           COALESCE(SUM(CASE WHEN millis IS NULL THEN 1 ELSE 0 END), 0),
           AVG(millis),
           MAX(millis)
         FROM latency_samples WHERE machine_id = ?1 AND at >= ?2",
        params![machine_id, since_secs],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )?;
    let last_ms = query_last_millis(conn, machine_id)?;
    Ok(LatencySummary::make(count, failed, avg_ms, max_ms, last_ms))
}

fn query_last_millis(conn: &Connection, machine_id: &str) -> rusqlite::Result<Option<i64>> {
    let row: Option<Option<i64>> = conn
        .query_row(
            "SELECT millis FROM latency_samples WHERE machine_id = ?1 ORDER BY at DESC LIMIT 1",
            params![machine_id],
            |r| r.get(0),
        )
        .optional()?;
    Ok(row.flatten())
}

fn query_buckets(
    conn: &Connection,
    machine_id: &str,
    since_secs: i64,
    bucket_seconds: i64,
    limit: usize,
) -> Result<Vec<LatencyPoint>, TelemetryStoreError> {
    let width = bucket_seconds.max(1);
    let mut stmt = conn.prepare(
        "SELECT (at / ?1) * ?1 AS slot, AVG(millis) AS average
         FROM latency_samples
         WHERE machine_id = ?2 AND at >= ?3
         GROUP BY slot ORDER BY slot DESC LIMIT ?4",
    )?;
    let mut points = stmt
        .query_map(params![width, machine_id, since_secs, limit as i64], |row| {
            Ok(LatencyPoint {
                t: row.get("slot")?,
                ms: row.get("average")?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    points.reverse();
    Ok(points)
}
