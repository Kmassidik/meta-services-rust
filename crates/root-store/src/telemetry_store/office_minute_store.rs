//! `OfficeMinuteStore`: SNMP router WAN interface bandwidth per minute (`office_minutes`).

use parking_lot::Mutex;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

use super::models::{
    in_immediate_tx, NetUsageDay, NetUsageFigures, NetUsageRange, TelemetryStoreError,
    MAX_USAGE_DAYS, NET_KEEP_DAYS, OFFICE_UTC_OFFSET_MINUTES, SECONDS_PER_DAY, SECONDS_PER_MINUTE,
};

/// One minute of office router traffic for a single WAN interface (`OfficeMinute`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct OfficeMinute {
    pub wan_index: i64,
    pub minute: i64,
    pub in_bytes: f64,
    pub out_bytes: f64,
    pub in_peak_bps: f64,
    pub out_peak_bps: f64,
    pub samples: i64,
}

impl OfficeMinute {
    pub const fn new(
        wan_index: i64,
        minute: i64,
        in_bytes: f64,
        out_bytes: f64,
        in_peak_bps: f64,
        out_peak_bps: f64,
        samples: i64,
    ) -> Self {
        Self {
            wan_index,
            minute,
            in_bytes,
            out_bytes,
            in_peak_bps,
            out_peak_bps,
            samples,
        }
    }
}

/// SQLite store for the `office_minutes` table (`OfficeMinuteStore.swift`).
#[derive(Clone)]
pub struct OfficeMinuteStore {
    conn: Arc<Mutex<Connection>>,
}

impl OfficeMinuteStore {
    /// Wraps a shared SQLite connection (`root.sqlite3`).
    pub fn from_conn(conn: Arc<Mutex<Connection>>) -> Self {
        Self { conn }
    }

    /// Alias for `from_conn`.
    pub fn new(conn: Arc<Mutex<Connection>>) -> Self {
        Self::from_conn(conn)
    }

    /// Additively upserts per-minute WAN interface readings inside `BEGIN IMMEDIATE`.
    pub fn record(&self, minutes: &[OfficeMinute]) -> Result<(), TelemetryStoreError> {
        let guard = self.conn.lock();
        in_immediate_tx(&guard, |conn| {
            let mut stmt = conn.prepare_cached(
                "INSERT INTO office_minutes
                 (wan_index, minute, in_bytes, out_bytes, in_peak_bps, out_peak_bps, samples)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT (wan_index, minute) DO UPDATE SET
                   in_bytes = in_bytes + excluded.in_bytes,
                   out_bytes = out_bytes + excluded.out_bytes,
                   in_peak_bps = MAX(in_peak_bps, excluded.in_peak_bps),
                   out_peak_bps = MAX(out_peak_bps, excluded.out_peak_bps),
                   samples = samples + excluded.samples",
            )?;
            for m in minutes {
                stmt.execute(params![
                    m.wan_index,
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

    /// Usage figures for `wan_index` over `[since_secs, until_secs)` in epoch seconds.
    pub fn usage(
        &self,
        wan_index: i64,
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
             FROM office_minutes
             WHERE wan_index = ?1 AND minute * 60 >= ?2 AND minute * 60 < ?3",
            params![wan_index, since_secs, until_secs],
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

    /// Usage figures for `wan_index` over `NetUsageRange` (`today`, `month`, `30d`) with `UTC+7` (`420` min) offset.
    pub fn usage_for_range(
        &self,
        wan_index: i64,
        range: NetUsageRange,
        now_secs: i64,
    ) -> Result<NetUsageFigures, TelemetryStoreError> {
        let since = range.start_secs(now_secs, OFFICE_UTC_OFFSET_MINUTES);
        let until = now_secs + SECONDS_PER_MINUTE;
        self.usage(wan_index, since, until)
    }

    /// Daily traffic summed across all WAN interfaces grouped by local midnight (`offset_minutes`), `LIMIT 31`.
    pub fn daily_totals(
        &self,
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
             FROM office_minutes
             WHERE minute >= ?3 AND minute < ?4
             GROUP BY day ORDER BY day ASC LIMIT ?5",
        )?;
        let rows = stmt
            .query_map(
                params![
                    offset_seconds,
                    SECONDS_PER_DAY,
                    since_minute,
                    until_minute,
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
        since_minute: i64,
        until_minute: i64,
    ) -> Result<Vec<NetUsageDay>, TelemetryStoreError> {
        self.daily_totals(since_minute, until_minute, OFFICE_UTC_OFFSET_MINUTES)
    }

    /// Deletes all rows with `minute < cutoff_minute` across all WAN interfaces.
    pub fn delete_older_than(&self, cutoff_minute: i64) -> Result<usize, TelemetryStoreError> {
        let conn = self.conn.lock();
        let deleted = conn.execute(
            "DELETE FROM office_minutes WHERE minute < ?1",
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
