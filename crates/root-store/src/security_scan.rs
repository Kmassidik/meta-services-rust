//! Security audit scan storage (`security_scan.rs`): per-machine audit runs and findings.
//! The parent scans every machine over its SSH/helper channel on a fixed cadence and
//! records findings here; the panel reads the latest run per machine.

use crate::db::{Database, DatabaseError, SqlValue};
use serde::{Deserialize, Serialize};

/// One check result inside a scan run.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanFinding {
    pub machine: String,
    pub check: String,
    pub status: String,
    pub detail: String,
}

/// A completed scan run with its findings.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanRun {
    pub id: i64,
    pub started_at: i64,
    pub finished_at: Option<i64>,
    pub findings: Vec<ScanFinding>,
}

/// What the panel shows for one machine: its latest scan outcome per check.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MachineScanSummary {
    pub machine: String,
    pub run_id: i64,
    pub finished_at: i64,
    pub findings: Vec<ScanFinding>,
}

const INSERT_RUN: &str = "INSERT INTO audit_runs (started_at) VALUES (?1)";
const FINISH_RUN: &str = "UPDATE audit_runs SET finished_at = ?1 WHERE id = ?2";
const INSERT_FINDING: &str = "INSERT INTO audit_findings (run_id, machine, check_name, status, detail) VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT (run_id, machine, check_name) DO UPDATE SET status = excluded.status, detail = excluded.detail";

/// Latest finished run per machine, as one SQL window query.
const LATEST_PER_MACHINE: &str = r#"
    SELECT f.machine, f.run_id, r.finished_at, f.check_name, f.status, f.detail
    FROM audit_findings f
    JOIN audit_runs r ON r.id = f.run_id
    WHERE r.finished_at IS NOT NULL
      AND f.run_id = (
        SELECT MAX(f2.run_id) FROM audit_findings f2
        JOIN audit_runs r2 ON r2.id = f2.run_id
        WHERE f2.machine = f.machine AND r2.finished_at IS NOT NULL
      )
    ORDER BY f.machine, f.check_name
"#;

#[derive(Clone)]
pub struct SecurityScanStore {
    db: Database,
}

impl SecurityScanStore {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    /// Opens a run and returns its id. The caller inserts findings, then finishes the run.
    pub fn start_run(&self, now: i64) -> Result<i64, DatabaseError> {
        self.db.execute(INSERT_RUN, &[SqlValue::Int(now)])?;
        let id = self
            .db
            .query("SELECT last_insert_rowid() AS id", &[])?
            .first()
            .and_then(|row| Some(row.int("id")))
            .unwrap_or(0);
        Ok(id)
    }

    pub fn record(&self, run_id: i64, finding: &ScanFinding) -> Result<(), DatabaseError> {
        self.db.execute(
            INSERT_FINDING,
            &[
                SqlValue::Int(run_id),
                SqlValue::Text(finding.machine.clone()),
                SqlValue::Text(finding.check.clone()),
                SqlValue::Text(finding.status.clone()),
                SqlValue::Text(finding.detail.clone()),
            ],
        )?;
        Ok(())
    }

    pub fn finish_run(&self, run_id: i64, now: i64) -> Result<(), DatabaseError> {
        self.db.execute(FINISH_RUN, &[SqlValue::Int(now), SqlValue::Int(run_id)])?;
        Ok(())
    }

    /// The latest finished scan for every machine that has one.
    pub fn latest_per_machine(&self) -> Result<Vec<MachineScanSummary>, DatabaseError> {
        let rows = self.db.query(LATEST_PER_MACHINE, &[])?;
        let mut order: Vec<String> = Vec::new();
        let mut by_machine: std::collections::HashMap<String, MachineScanSummary> = std::collections::HashMap::new();
        for row in rows {
            let machine = row.string_owned("machine");
            let entry = by_machine.entry(machine.clone()).or_insert_with(|| {
                order.push(machine.clone());
                MachineScanSummary {
                    machine: machine.clone(),
                    run_id: row.int("run_id"),
                    finished_at: row.int("finished_at"),
                    findings: Vec::new(),
                }
            });
            entry.findings.push(ScanFinding {
                machine,
                check: row.string_owned("check_name"),
                status: row.string_owned("status"),
                detail: row.string_owned("detail"),
            });
        }
        Ok(order.into_iter().filter_map(|m| by_machine.remove(&m)).collect())
    }
}
