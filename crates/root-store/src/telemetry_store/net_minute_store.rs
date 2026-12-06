//! `NetMinuteStore`: per-machine per-minute network bandwidth (`net_minutes`).

use parking_lot::Mutex;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

use super::models::{
    in_immediate_tx, NetSeriesPoint, NetSeriesRange, NetUsageDay, NetUsageFigures, NetUsageRange,
    TelemetryStoreError, MAX_USAGE_DAYS, NET_KEEP_DAYS, OFFICE_UTC_OFFSET_MINUTES, SECONDS_PER_DAY,
    SECONDS_PER_MINUTE,
};

/// One minute of network traffic for a single machine (`NetMinute`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NetMinute {
    pub machine_id: String,
    pub minute: i64,
    pub in_bytes: f64,
    pub out_bytes: f64,
    pub in_peak_bps: f64,
    pub out_peak_bps: f64,
    pub samples: i64,
}

impl NetMinute {
    pub fn new(
        machine_id: impl Into<String>,
        minute: i64,
        in_bytes: f64,
        out_bytes: f64,
        in_peak_bps: f64,
        out_peak_bps: f64,
        samples: i64,
    ) -> Self {
        Self {
            machine_id: machine_id.into(),
            minute,
            in_bytes,
            out_bytes,
            in_peak_bps,
            out_peak_bps,
            samples,
        }
    }
}

/// SQLite store for the `net_minutes` table (`NetMinuteStore.swift`).
#[derive(Clone)]
pub struct NetMinuteStore {
    conn: Arc<Mutex<Connection>>,
}

impl NetMinuteStore {
    /// Wraps a shared SQLite connection (`root.sqlite3`).
    pub fn from_conn(conn: Arc<Mutex<Connection>>) -> Self {
        Self { conn }
    }

    /// Alias for `from_conn`.
    pub fn new(conn: Arc<Mutex<Connection>>) -> Self {
        Self::from_conn(conn)
    }

    /// Additively upserts per-minute network readings inside `BEGIN IMMEDIATE`.
    pub fn record(&self, minutes: &[NetMinute]) -> Result<(), TelemetryStoreError> {
        let guard = self.conn.lock();
        in_immediate_tx(&guard, |conn| {
            let mut stmt = conn.prepare_cached(
                "INSERT INTO net_minutes
                 (machine_id, minute, in_bytes, out_bytes, in_peak_bps, out_peak_bps, samples)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT (machine_id, minute) DO UPDATE SET
                   in_bytes = in_bytes + excluded.in_bytes,
                   out_bytes = out_bytes + excluded.out_bytes,
                   in_peak_bps = MAX(in_peak_bps, excluded.in_peak_bps),
                   out_peak_bps = MAX(out_peak_bps, excluded.out_peak_bps),
                   samples = samples + excluded.samples",
            )?;
            for m in minutes {
                stmt.execute(params![
                    m.machine_id,
                    m.minute,
                    m.in_bytes,
                    m.out_bytes,
                    m.in_peak_bps,
                    m.out_peak_bps,
                    m.samples,
                ])?;
            }
            Ok(())
        })
    }

    /// Usage figures for `machine_id` over `[since_secs, until_secs)` in epoch seconds.
    pub fn usage(
        &self,
        machine_id: &str,
        since_secs: i64,
        until_secs: i64,
    ) -> Result<NetUsageFigures, TelemetryStoreError> {
        let conn = self.conn.lock();
        let figures = conn.query_row(
            "SELECT
               COALESCE(SUM(in_bytes), 0.0),
               COALESCE(SUM(out_bytes), 0.0),
               COALESCE(MAX(in_peak_bps), 0.0),
               COALESCE(MAX(out_peak_bps), 0.0)
             FROM net_minutes
             WHERE machine_id = ?1 AND minute * 60 >= ?2 AND minute * 60 < ?3",
            params![machine_id, since_secs, until_secs],
            |row| {
                Ok(NetUsageFigures {
                    in_bytes: row.get(0)?,
                    out_bytes: row.get(1)?,
                    in_peak_bps: row.get(2)?,
                    out_peak_bps: row.get(3)?,
                })
            },
        )?;
        Ok(figures)
    }

    /// Usage figures for `machine_id` using named `NetUsageRange` (`today`, `month`, `30d`) with `UTC+7` (`420` min) offset.
    pub fn usage_for_range(
        &self,
        machine_id: &str,
        range: NetUsageRange,
        now_secs: i64,
    ) -> Result<NetUsageFigures, TelemetryStoreError> {
        let since = range.start_secs(now_secs, OFFICE_UTC_OFFSET_MINUTES);
        let until = now_secs + SECONDS_PER_MINUTE;
        self.usage(machine_id, since, until)
    }

    /// Daily traffic grouped by local midnight (`offset_minutes`, e.g. `420` for `UTC+7`), `LIMIT 31` (`daily_totals` / `daily`).
    /// Pass `machine_id = None` to sum across all machines.
    pub fn daily_totals(
        &self,
        machine_id: Option<&str>,
        since_minute: i64,
        until_minute: i64,
        offset_minutes: i64,
    ) -> Result<Vec<NetUsageDay>, TelemetryStoreError> {
        let offset_seconds = offset_minutes * SECONDS_PER_MINUTE;
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT
               (minute * 60 + ?1) / ?2 AS day,
               COALESCE(SUM(in_bytes), 0.0) AS in_bytes,
               COALESCE(SUM(out_bytes), 0.0) AS out_bytes,
               COALESCE(MAX(in_peak_bps), 0.0) AS in_peak,
               COALESCE(MAX(out_peak_bps), 0.0) AS out_peak
             FROM net_minutes
             WHERE minute >= ?3 AND minute < ?4 AND (?5 IS NULL OR machine_id = ?5)
             GROUP BY day ORDER BY day ASC LIMIT ?6",
        )?;
        let rows = stmt
            .query_map(
                params![
                    offset_seconds,
                    SECONDS_PER_DAY,
                    since_minute,
                    until_minute,
                    machine_id,
                    MAX_USAGE_DAYS,
                ],
                |row| {
                    let day: i64 = row.get("day")?;
                    Ok(NetUsageDay {
                        day_start: day * SECONDS_PER_DAY - offset_seconds,
                        in_bytes: row.get("in_bytes")?,
                        out_bytes: row.get("out_bytes")?,
                        in_peak_bps: row.get("in_peak")?,
                        out_peak_bps: row.get("out_peak")?,
                    })
                },
            )?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Convenience `daily` helper defaulting to `UTC+7` (`420` min offset).
    pub fn daily(
        &self,
        machine_id: Option<&str>,
        since_minute: i64,
        until_minute: i64,
    ) -> Result<Vec<NetUsageDay>, TelemetryStoreError> {
        self.daily_totals(
            machine_id,
            since_minute,
            until_minute,
            OFFICE_UTC_OFFSET_MINUTES,
        )
    }

    /// Bucketed speed series for `machine_id` over `[since_minute, until_minute)`, keeping newest `limit` oldest-first.
    pub fn series(
        &self,
        machine_id: &str,
        since_minute: i64,
        until_minute: i64,
        bucket_seconds: i64,
        limit: usize,
    ) -> Result<Vec<NetSeriesPoint>, TelemetryStoreError> {
        let width = bucket_seconds.max(1);
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT
               (minute * ?1) / ?2 AS slot,
               COALESCE(SUM(in_bytes), 0.0) AS in_bytes,
               COALESCE(SUM(out_bytes), 0.0) AS out_bytes,
               COALESCE(MAX(in_peak_bps), 0.0) AS in_peak,
               COALESCE(MAX(out_peak_bps), 0.0) AS out_peak
             FROM net_minutes
             WHERE machine_id = ?3 AND minute >= ?4 AND minute < ?5
             GROUP BY slot ORDER BY slot DESC LIMIT ?6",
        )?;
        let mut points = stmt
            .query_map(
                params![
                    SECONDS_PER_MINUTE,
                    width,
                    machine_id,
                    since_minute,
                    until_minute,
                    limit as i64,
                ],
                |row| {
                    let slot: i64 = row.get("slot")?;
                    Ok(NetSeriesPoint::from_bucket(
                        slot * width,
                        row.get("in_bytes")?,
                        row.get("out_bytes")?,
                        row.get("in_peak")?,
                        row.get("out_peak")?,
                        width,
                    ))
                },
            )?
            .collect::<Result<Vec<_>, _>>()?;
        points.reverse();
        Ok(points)
    }

    /// High-level `machine_series` for `NetSeriesRange` (`24h` -> `120s`, `7d` -> `900s`, `30d` -> `3600s` buckets).
    pub fn machine_series(
        &self,
        machine_id: &str,
        range: NetSeriesRange,
        now_secs: i64,
    ) -> Result<Vec<NetSeriesPoint>, TelemetryStoreError> {
        let since_minute = range.start_secs(now_secs) / SECONDS_PER_MINUTE;
        let until_minute = now_secs / SECONDS_PER_MINUTE + 1;
        self.series(
            machine_id,
            since_minute,
            until_minute,
            range.bucket_seconds(),
            NetSeriesRange::MAX_POINTS,
        )
    }

    /// Deletes all rows with `minute < cutoff_minute`.
    pub fn delete_older_than(&self, cutoff_minute: i64) -> Result<usize, TelemetryStoreError> {
        let conn = self.conn.lock();
        let deleted = conn.execute(
            "DELETE FROM net_minutes WHERE minute < ?1",
            params![cutoff_minute],
        )?;
        Ok(deleted)
    }

    /// Convenience 30-day retention prune relative to `now_secs`.
    pub fn prune_30d(&self, now_secs: i64) -> Result<usize, TelemetryStoreError> {
        let cutoff_minute = (now_secs - NET_KEEP_DAYS * SECONDS_PER_DAY) / SECONDS_PER_MINUTE;
        self.delete_older_than(cutoff_minute)
    }
}
