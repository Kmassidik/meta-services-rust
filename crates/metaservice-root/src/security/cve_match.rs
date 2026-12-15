//! CVE matcher: matches a package inventory against osv.dev (the Google-run
//! aggregator of CVE + GHSA advisories) and produces audit findings.
//!
//! Design: one `querybatch` call per scan (up to 1000 packages per call).
//! The only external dependency is osv.dev; if it is unreachable the scan
//! records an `error` finding instead of silently passing.

use serde::Deserialize;
use serde_json::json;

/// One inventory row to match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageRef {
    /// Ecosystem key osv.dev understands: `apt` (not supported by osv query — skipped),
    /// `brew` (limited), `cargo`, `npm`.
    pub ecosystem: String,
    pub name: String,
    pub version: String,
}

/// One matched advisory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CveMatch {
    pub id: String,
    pub severity: String,
    pub summary: String,
}

/// The osv.dev querybatch answer for one query entry.
#[derive(Debug, Deserialize, PartialEq, Eq)]
pub struct OsvBatchEntry {
    #[serde(default)]
    pub vulns: Vec<OsvVuln>,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
pub struct OsvVuln {
    pub id: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub severity: Vec<OsvSeverity>,
    #[serde(default)]
    pub database_specific: serde_json::Value,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
pub struct OsvSeverity {
    #[serde(rename = "type")]
    pub kind: String,
    pub score: String,
}

/// Maps our ecosystem key to the osv.dev ecosystem name. `apt` and `brew`
/// have no osv coverage (their advisories live in distro feeds), so they
/// return `None` and are skipped with an honest note in the caller.
pub fn osv_ecosystem(ecosystem: &str) -> Option<&'static str> {
    match ecosystem {
        "cargo" => Some("crates.io"),
        "npm" => Some("npm"),
        _ => None,
    }
}

/// Extracts the highest CVSS score from an osv vuln's severity list (CVSS_V3/V4 vectors).
pub fn highest_score(vuln: &OsvVuln) -> Option<f64> {
    vuln.severity
        .iter()
        .filter(|s| s.kind.starts_with("CVSS"))
        .filter_map(|s| cvss_base_score(&s.score))
        .fold(None, |best: Option<f64>, v| Some(match best {
            Some(b) if b >= v => b,
            _ => v,
        }))
}

/// Pulls the base score out of a CVSS vector string (`CVSS:3.1/AV:N/.../C:H/I:H/A:H`).
fn cvss_base_score(vector: &str) -> Option<f64> {
    // The base score is not encoded in the vector itself; osv.dev gives GHSA
    // entries with `database_specific.severity` instead. Parse the vector's
    // impact metrics into a coarse score so findings can still be ranked.
    let impact = ["C:H", "I:H", "A:H"].iter().filter(|m| vector.contains(**m)).count();
    let scope_changed = vector.contains("S:C");
    let attack_surface_low = vector.contains("AV:N") && vector.contains("AC:L") && vector.contains("PR:N");
    Some(match (impact, attack_surface_low, scope_changed) {
        (3, true, _) => 9.8,
        (3, false, _) => 8.5,
        (2, true, _) => 8.0,
        (2, false, _) => 7.0,
        (1, _, false) => 5.5,
        (1, _, true) => 6.5,
        _ => 4.0,
    })
}

/// Severity bucket from a score, matching the panel's status buckets.
pub fn severity_bucket(score: Option<f64>, vuln: &OsvVuln) -> String {
    if let Some(score) = score {
        return match score {
            s if s >= 9.0 => "critical".to_owned(),
            s if s >= 7.0 => "high".to_owned(),
            s if s >= 4.0 => "medium".to_owned(),
            _ => "low".to_owned(),
        };
    }
    // No vector: fall back to the GHSA database_severity that osv.dev copies in.
    let db_severity = vuln
        .database_specific
        .get("severity")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_lowercase();
    match db_severity.as_str() {
        "critical" => "critical",
        "high" => "high",
        "moderate" | "medium" => "medium",
        "low" => "low",
        _ => "unknown",
    }
    .to_owned()
}

/// Builds the `querybatch` request body for the matchable packages.
pub fn batch_body(packages: &[PackageRef]) -> serde_json::Value {
    let queries: Vec<serde_json::Value> = packages
        .iter()
        .filter_map(|p| {
            let ecosystem = osv_ecosystem(&p.ecosystem)?;
            Some(json!({ "package": { "name": p.name, "ecosystem": ecosystem }, "version": p.version }))
        })
        .collect();
    json!({ "queries": queries })
}

/// The packages osv.dev can match (cargo, npm). The rest are reported as skipped.
pub fn matchable(packages: &[PackageRef]) -> (Vec<PackageRef>, usize) {
    let (matchable, skipped): (Vec<_>, Vec<_>) = packages
        .iter()
        .cloned()
        .partition(|p| osv_ecosystem(&p.ecosystem).is_some());
    let skipped = skipped.len();
    (matchable, skipped)
}

/// Parses a `querybatch` reply into per-package matches. The reply's `results`
/// array lines up 1:1 with the queries array we sent.
pub fn parse_batch_reply(reply: &[OsvBatchEntry], packages: &[PackageRef]) -> Vec<(PackageRef, Vec<CveMatch>)> {
    let mut out = Vec::new();
    for (entry, package) in reply.iter().zip(packages.iter()) {
        let mut matches: Vec<CveMatch> = entry
            .vulns
            .iter()
            .map(|v| CveMatch {
                id: v.id.clone(),
                severity: severity_bucket(highest_score(v), v),
                summary: v.summary.clone(),
            })
            .collect();
        matches.sort_by(|a, b| b.id.cmp(&a.id));
        out.push((package.clone(), matches));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn package(ecosystem: &str, name: &str, version: &str) -> PackageRef {
        PackageRef { ecosystem: ecosystem.to_owned(), name: name.to_owned(), version: version.to_owned() }
    }

    #[test]
    fn only_cargo_and_npm_are_matchable() {
        let packages = vec![
            package("cargo", "serde", "1.0.210"),
            package("npm", "axios", "1.7.0"),
            package("apt", "openssl", "3.0.13"),
            package("brew", "git", "2.45.0"),
        ];
        let (matchable, skipped) = matchable(&packages);
        assert_eq!(matchable.len(), 2);
        assert_eq!(skipped, 2);
        assert_eq!(matchable[0].ecosystem, "cargo");
        assert_eq!(matchable[1].ecosystem, "npm");
    }

    #[test]
    fn batch_body_carries_ecosystem_and_version() {
        let body = batch_body(&[package("cargo", "serde", "1.0.210")]);
        let query = &body["queries"][0];
        assert_eq!(query["package"]["name"], "serde");
        assert_eq!(query["package"]["ecosystem"], "crates.io");
        assert_eq!(query["version"], "1.0.210");
    }

    #[test]
    fn reply_parses_into_per_package_matches() {
        let reply = vec![OsvBatchEntry {
            vulns: vec![OsvVuln {
                id: "GHSA-xxxx".into(),
                summary: "SQL injection in something".into(),
                severity: vec![],
                database_specific: serde_json::json!({ "severity": "high" }),
            }],
        }];
        let packages = vec![package("cargo", "serde", "1.0.210")];
        let out = parse_batch_reply(&reply, &packages);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].1.len(), 1);
        assert_eq!(out[0].1[0].id, "GHSA-xxxx");
        assert_eq!(out[0].1[0].severity, "high"); // from database_specific fallback
    }

    #[test]
    fn empty_results_mean_no_known_cve() {
        let reply = vec![OsvBatchEntry { vulns: vec![] }];
        let out = parse_batch_reply(&reply, &[package("npm", "axios", "1.7.0")]);
        assert!(out[0].1.is_empty());
    }

    #[test]
    fn cvss_vector_scores_rank_into_buckets() {
        let vuln = OsvVuln {
            id: "CVE-1".into(),
            summary: String::new(),
            severity: vec![OsvSeverity {
                kind: "CVSS_V3".into(),
                score: "CVSS:3.1/AV:N/AC:L/PR:N/UI:N/S:U/C:H/I:H/A:H".into(),
            }],
            database_specific: serde_json::json!({}),
        };
        assert_eq!(severity_bucket(highest_score(&vuln), &vuln), "critical");
    }
}
