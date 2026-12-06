//! Overview read side of `SecurityStore`: `overview`, `failed_totals`, `blocked_totals`, top-8, `daily`, `buckets`, and bans.

use rusqlite::{params, Connection};
use std::collections::{HashMap, HashSet};

use super::ingest::SecurityStore;
use super::models::{
    SecurityRange, SecurityStoreError, SecurityTime, SecurityWindow, BUCKET_MINUTES,
    MAX_BLOCKED_ROWS, TOP_ROWS_LIMIT,
};
use super::replies::{
    bans_in_force, SecurityBlockCandidate, SecurityBucketRow, SecurityDailyRow,
    SecurityMachineLine, SecurityOverviewReply, SecurityTopRow, SecurityWatchedMachine,
};

impl SecurityStore {
    /// Failed-login totals per machine in `window` (`failedTotals(in:)`).
    pub fn failed_totals(
        &self,
        window: &SecurityWindow,
    ) -> Result<HashMap<String, i64>, SecurityStoreError> {
        let conn = self.conn.lock();
        query_failed_totals(&conn, window)
    }

    /// Failed-login totals per machine from UTC day `first_day` (`YYYY-MM-DD`).
    pub fn failed_totals_since_day(
        &self,
        first_day: &str,
    ) -> Result<HashMap<String, i64>, SecurityStoreError> {
        self.failed_totals(&SecurityWindow::Days {
            from: first_day.to_string(),
        })
    }

    /// Blocked-event totals per machine since `start_secs` (`blockedTotals(since:)`).
    pub fn blocked_totals(&self, start_secs: i64) -> Result<HashMap<String, i64>, SecurityStoreError> {
        let conn = self.conn.lock();
        query_blocked_totals(&conn, start_secs)
    }

    /// Top 8 non-empty usernames in `window` (`NULLIF(user, '') IS NOT NULL`).
    pub fn top_users(&self, window: &SecurityWindow) -> Result<Vec<SecurityTopRow>, SecurityStoreError> {
        let conn = self.conn.lock();
        query_top_users(&conn, window)
    }

    /// Top 8 non-empty usernames since UTC day `first_day`.
    pub fn top_users_since_day(
        &self,
        first_day: &str,
    ) -> Result<Vec<SecurityTopRow>, SecurityStoreError> {
        self.top_users(&SecurityWindow::Days {
            from: first_day.to_string(),
        })
    }

    /// Top 8 non-empty IP/host addresses in `window` (`NULLIF(address, '') IS NOT NULL`).
    pub fn top_addresses(
        &self,
        window: &SecurityWindow,
    ) -> Result<Vec<SecurityTopRow>, SecurityStoreError> {
        let conn = self.conn.lock();
        query_top_addresses(&conn, window)
    }

    /// Top 8 non-empty IP/host addresses since UTC day `first_day`.
    pub fn top_addresses_since_day(
        &self,
        first_day: &str,
    ) -> Result<Vec<SecurityTopRow>, SecurityStoreError> {
        self.top_addresses(&SecurityWindow::Days {
            from: first_day.to_string(),
        })
    }

    /// Failed logins per UTC day and machine from `first_day` (`>=`), oldest first (`daily(sinceDay:)`).
    pub fn daily(&self, first_day: &str) -> Result<Vec<SecurityDailyRow>, SecurityStoreError> {
        let conn = self.conn.lock();
        query_daily(&conn, first_day)
    }

    /// Failed logins per 10-minute bucket and machine strictly after `from_bucket` (`bucket_start > ?`).
    pub fn buckets(&self, from_bucket: &str) -> Result<Vec<SecurityBucketRow>, SecurityStoreError> {
        let conn = self.conn.lock();
        query_buckets(&conn, from_bucket)
    }

    /// Latest block/unblock candidates whose latest event is `blocked`, with `attempts` in `window`.
    pub fn block_candidates(
        &self,
        window: &SecurityWindow,
    ) -> Result<Vec<SecurityBlockCandidate>, SecurityStoreError> {
        let conn = self.conn.lock();
        query_block_candidates(&conn, window)
    }

    /// Convenience `block_candidates` since UTC day `first_day`.
    pub fn block_candidates_since_day(
        &self,
        first_day: &str,
    ) -> Result<Vec<SecurityBlockCandidate>, SecurityStoreError> {
        self.block_candidates(&SecurityWindow::Days {
            from: first_day.to_string(),
        })
    }

    /// Full `overview` calculation (`SecurityService.overview`):
    /// - `1h/6h/12h/24h` uses `failed_buckets`; `7d/30d/90d` uses `failed_daily`.
    /// - Top 8 users/addresses using `NULLIF(user, '')` / `NULLIF(address, '')`.
    /// - Active bans (`until_time IS NULL` or `until_time > now`).
    pub fn overview(
        &self,
        range: SecurityRange,
        known_machines: &[SecurityWatchedMachine],
        now_secs: i64,
    ) -> Result<SecurityOverviewReply, SecurityStoreError> {
        let window = range.window(now_secs);
        let states = self.states()?;
        let conn = self.conn.lock();
        let failed = query_failed_totals(&conn, &window)?;
        let blocked = query_blocked_totals(&conn, range.start_secs(now_secs))?;
        let candidates = query_block_candidates(&conn, &window)?;
        let top_users = query_top_users(&conn, &window)?;
        let top_addresses = query_top_addresses(&conn, &window)?;

        let known_ids: HashSet<&str> = known_machines.iter().map(|m| m.id.as_str()).collect();
        let mut lines = Vec::with_capacity(known_machines.len());
        let mut watched_ids: HashSet<&str> = HashSet::new();

        for machine in known_machines {
            let line = build_machine_line(machine, &states, &failed, &blocked);
            if line.reported {
                watched_ids.insert(machine.id.as_str());
            }
            lines.push(line);
        }

        let blocked_now = bans_in_force(&candidates, now_secs)
            .into_iter()
            .filter(|row| known_ids.contains(row.machine.as_str()))
            .collect();

        let (daily, buckets) = match &window {
            SecurityWindow::Buckets { from } => {
                let b = query_buckets(&conn, from)?
                    .into_iter()
                    .filter(|r| watched_ids.contains(r.machine.as_str()))
                    .collect();
                (Vec::new(), b)
            }
            SecurityWindow::Days { .. } => {
                let d = query_daily(&conn, &range.first_day(now_secs))?
                    .into_iter()
                    .filter(|r| watched_ids.contains(r.machine.as_str()))
                    .collect();
                (d, Vec::new())
            }
        };

        Ok(SecurityOverviewReply {
            range: range.as_str().to_string(),
            generated_at: SecurityTime::text(now_secs),
            machines: lines,
            blocked_now,
            top_users,
            top_addresses,
            daily,
            buckets,
            bucket_minutes: BUCKET_MINUTES,
        })
    }
}

fn build_machine_line(
    machine: &SecurityWatchedMachine,
    states: &HashMap<String, super::models::SecurityMachineState>,
    failed: &HashMap<String, i64>,
    blocked: &HashMap<String, i64>,
) -> SecurityMachineLine {
    if !machine.serves_security {
        return SecurityMachineLine::not_watched(&machine.id);
    }
    let Some(state) = states.get(&machine.id) else {
        return SecurityMachineLine::not_watched(&machine.id);
    };
    let Some(reported_at) = state.last_reported.as_ref() else {
        return SecurityMachineLine::not_watched(&machine.id);
    };
    SecurityMachineLine {
        machine: machine.id.clone(),
        reported: true,
        last_reported: Some(reported_at.clone()),
        baseline: state.baseline.clone(),
        failed: Some(*failed.get(&machine.id).unwrap_or(&0)),
        blocked: Some(*blocked.get(&machine.id).unwrap_or(&0)),
    }
}

fn query_failed_totals(
    conn: &Connection,
    window: &SecurityWindow,
) -> Result<HashMap<String, i64>, SecurityStoreError> {
    let (kind, slot) = window.bound();
    let mut stmt = conn.prepare(
        "SELECT machine, COALESCE(SUM(count), 0) AS total
         FROM failed_slots WHERE kind = ?1 AND slot >= ?2 GROUP BY machine",
    )?;
    let mut out = HashMap::new();
    let mut rows = stmt.query(params![kind, slot])?;
    while let Some(row) = rows.next()? {
        out.insert(row.get("machine")?, row.get("total")?);
    }
    Ok(out)
}

fn query_blocked_totals(
    conn: &Connection,
    start_secs: i64,
) -> Result<HashMap<String, i64>, SecurityStoreError> {
    let start_text = SecurityTime::text(start_secs);
    let mut stmt = conn.prepare(
        "SELECT machine, COUNT(*) AS total
         FROM events WHERE type = 'blocked' AND time >= ?1 GROUP BY machine",
    )?;
    let mut out = HashMap::new();
    let mut rows = stmt.query(params![start_text])?;
    while let Some(row) = rows.next()? {
        out.insert(row.get("machine")?, row.get("total")?);
    }
    Ok(out)
}

fn query_top_users(
    conn: &Connection,
    window: &SecurityWindow,
) -> Result<Vec<SecurityTopRow>, SecurityStoreError> {
    let (kind, slot) = window.bound();
    let mut stmt = conn.prepare(
        "SELECT NULLIF(user, '') AS name, SUM(count) AS total
         FROM failed_slots
         WHERE kind = ?1 AND slot >= ?2 AND NULLIF(user, '') IS NOT NULL
         GROUP BY name ORDER BY total DESC, name ASC LIMIT ?3",
    )?;
    let rows = stmt
        .query_map(params![kind, slot, TOP_ROWS_LIMIT as i64], |row| {
            Ok(SecurityTopRow {
                name: row.get("name")?,
                count: row.get("total")?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn query_top_addresses(
    conn: &Connection,
    window: &SecurityWindow,
) -> Result<Vec<SecurityTopRow>, SecurityStoreError> {
    let (kind, slot) = window.bound();
    let mut stmt = conn.prepare(
        "SELECT NULLIF(address, '') AS name, SUM(count) AS total
         FROM failed_slots
         WHERE kind = ?1 AND slot >= ?2 AND NULLIF(address, '') IS NOT NULL
         GROUP BY name ORDER BY total DESC, name ASC LIMIT ?3",
    )?;
    let rows = stmt
        .query_map(params![kind, slot, TOP_ROWS_LIMIT as i64], |row| {
            Ok(SecurityTopRow {
                name: row.get("name")?,
                count: row.get("total")?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn query_daily(conn: &Connection, first_day: &str) -> Result<Vec<SecurityDailyRow>, SecurityStoreError> {
    let mut stmt = conn.prepare(
        "SELECT day, machine, SUM(count) AS total
         FROM failed_daily WHERE day >= ?1
         GROUP BY day, machine ORDER BY day ASC, machine ASC",
    )?;
    let rows = stmt
        .query_map(params![first_day], |row| {
            Ok(SecurityDailyRow {
                day: row.get("day")?,
                machine: row.get("machine")?,
                failed: row.get("total")?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn query_buckets(
    conn: &Connection,
    from_bucket: &str,
) -> Result<Vec<SecurityBucketRow>, SecurityStoreError> {
    let mut stmt = conn.prepare(
        "SELECT bucket_start, machine, SUM(count) AS total
         FROM failed_buckets WHERE bucket_start > ?1
         GROUP BY bucket_start, machine ORDER BY bucket_start ASC, machine ASC",
    )?;
    let rows = stmt
        .query_map(params![from_bucket], |row| {
            Ok(SecurityBucketRow {
                start: row.get("bucket_start")?,
                machine: row.get("machine")?,
                failed: row.get("total")?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn query_block_candidates(
    conn: &Connection,
    window: &SecurityWindow,
) -> Result<Vec<SecurityBlockCandidate>, SecurityStoreError> {
    let (kind, slot) = window.bound();
    let mut stmt = conn.prepare(
        "SELECT
           machine,
           address,
           time,
           until_time,
           (SELECT SUM(f.count) FROM failed_slots f
            WHERE f.kind = ?1 AND f.slot >= ?2 AND f.machine = latest.machine AND f.address = latest.address) AS attempts
         FROM (
           SELECT machine, address, time, until_time, type,
                  ROW_NUMBER() OVER (PARTITION BY machine, address ORDER BY time DESC, id DESC) AS position
           FROM events
           WHERE type IN ('blocked', 'unblocked') AND address IS NOT NULL
         ) AS latest
         WHERE position = 1 AND type = 'blocked'
         ORDER BY time DESC LIMIT ?3",
    )?;
    let rows = stmt
        .query_map(params![kind, slot, MAX_BLOCKED_ROWS as i64], |row| {
            Ok(SecurityBlockCandidate {
                machine: row.get("machine")?,
                address: row.get("address")?,
                since: row.get("time")?,
                until: row.get("until_time")?,
                attempts: row.get("attempts")?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}
