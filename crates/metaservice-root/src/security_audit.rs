//! Periodic security audit of every machine over the parent's SSH channel.
//! Kurnia, 2026-12-15: run every 3–5 h, record findings per machine, show them in the panel.
//! All checks are read-only shell commands; nothing on the machines is changed.

use crate::agent_client::{AgentCall, AgentClient};
use crate::remote::ssh_process::RemoteSsh;
use ms_core::Clock;
use root_store::{RemoteMachineStore, SecurityScanStore, ScanFinding};
use root_core::remote::remote_login_target::{RemoteLoginTarget, StoredMachine};
use root_core::remote::remote_requests::Login;
use std::sync::Arc;
use std::time::Duration;

use crate::security::cve_match::{self, PackageRef};

/// One machine, one script, generous timeout: updates check can take a while.
const AUDIT_TIMEOUT: Duration = Duration::from_secs(120);

/// The audit script. Read-only; prints `KEY=VALUE` lines the parent parses.
/// Checks: disk usage, sshd password/root auth, listening port count, pending
/// package updates (Linux only), uptime days, pf blocklist size (macOS only).
const AUDIT_SCRIPT: &str = r#"
disk_pct=$(df / | awk 'NR==2 {gsub("%","",$5); print $5}')
sshd_password=$(sudo sshd -T 2>/dev/null | grep '^passwordauthentication' | awk '{print $2}')
[ -z "$sshd_password" ] && sshd_password=$(grep -c '^PasswordAuthentication yes' /etc/ssh/sshd_config 2>/dev/null | awk '{print ($1>0)?"yes":"no"}')
sshd_root=$(sudo sshd -T 2>/dev/null | grep '^permitrootlogin' | awk '{print $2}')
[ -z "$sshd_root" ] && sshd_root=$(grep '^PermitRootLogin' /etc/ssh/sshd_config 2>/dev/null | awk '{print $2}')
[ -z "$sshd_root" ] && sshd_root=prohibit-password
listeners=$(ss -tln 2>/dev/null | grep -c LISTEN)
uptime_days=$(uptime | sed 's/.*up \([^,]*\), .*/\1/' | tr -d ' ')
echo "DISK_PCT=$disk_pct"
echo "SSHD_PASSWORD=$sshd_password"
echo "SSHD_ROOT=$sshd_root"
echo "LISTENERS=$listeners"
echo "UPTIME_DAYS=$uptime_days"
if command -v apt-get >/dev/null 2>&1; then
  echo "UPDATES_PENDING=$(apt list --upgradable 2>/dev/null | grep -c upgradable)"
fi
if command -v pfctl >/dev/null 2>&1; then
  echo "PF_BLOCKLIST=$(sudo pfctl -t metaservice_blocklist -T show 2>/dev/null | wc -l | tr -d ' ')"
fi
"#;

#[derive(Clone)]
pub struct SecurityAuditService {
    agents: AgentClient,
    http: reqwest::Client,
    ssh: Arc<RemoteSsh>,
    remote_machines: RemoteMachineStore,
    store: SecurityScanStore,
    clock: Arc<dyn Clock>,
    interval_hours: i64,
}

impl SecurityAuditService {
    pub fn new(
        agents: AgentClient,
        ssh: Arc<RemoteSsh>,
        remote_machines: RemoteMachineStore,
        store: SecurityScanStore,
        clock: Arc<dyn Clock>,
        interval_hours: i64,
        http: reqwest::Client,
    ) -> Self {
        Self { agents, ssh, remote_machines, store, clock, interval_hours: interval_hours.clamp(1, 24), http }
    }

    pub fn interval_hours(&self) -> i64 {
        self.interval_hours
    }

    pub fn store(&self) -> &SecurityScanStore {
        &self.store
    }

    pub fn spawn(self) {
        let first_delay = Duration::from_secs(30);
        let interval = Duration::from_secs((self.interval_hours * 3600) as u64);
        tokio::spawn(async move {
            tokio::time::sleep(first_delay).await;
            loop {
                self.run_once().await;
                tokio::time::sleep(interval).await;
            }
        });
    }

    async fn run_once(&self) {
        let now = self.clock.now_secs();
        let Ok(run_id) = self.store.start_run(now) else { return };
        for (machine, host, port, user) in self.machine_targets() {
            let stored = StoredMachine::new(&host, port, &user, "");
            let Some(resolved) =
                RemoteLoginTarget::Stored { machine: machine.clone() }.resolved(Login::ParentKey, Some(&stored))
            else {
                continue;
            };
            let Ok(credentials) = self.ssh.credentials(&resolved.login).await else {
                let _ = self.store.record(run_id, &ScanFinding { machine: machine.clone(), check: "reachable".into(), status: "error".into(), detail: "could not resolve credentials".into() });
                continue;
            };
            let Ok(result) = self
                .ssh
                .run_command("sh -s", &AUDIT_SCRIPT.as_bytes().to_vec(), &resolved.target, &credentials, AUDIT_TIMEOUT)
                .await
            else {
                let _ = self.store.record(run_id, &ScanFinding { machine: machine.clone(), check: "reachable".into(), status: "error".into(), detail: "ssh failed".into() });
                continue;
            };
            for finding in parse_output(&machine, &result.output) {
                let _ = self.store.record(run_id, &finding);
            }
            // CVE matching for lockfile dependencies (cargo, npm), reported by
            // the helper's /v1/inventory. apt/brew are skipped (no osv.dev
            // coverage) with an honest note.
            let mut combined = result.output.clone();
            let call = AgentCall { timeout: Some(Duration::from_secs(60)), ..AgentCall::default() };
            if let Ok(reply) = self.agents.call(&machine, "GET", "/v1/inventory", call).await {
                if reply.status == 200 {
                    if let Ok(inv) = serde_json::from_slice::<serde_json::Value>(&reply.data) {
                        if let Some(packages) = inv.get("packages").and_then(|p| p.as_array()) {
                            for package in packages {
                                let (Some(ecosystem), Some(name), Some(version)) = (
                                    package.get("ecosystem").and_then(|v| v.as_str()),
                                    package.get("name").and_then(|v| v.as_str()),
                                    package.get("version").and_then(|v| v.as_str()),
                                ) else {
                                    continue;
                                };
                                if ecosystem == "cargo" || ecosystem == "npm" {
                                    combined.push_str(&format!("CVE_LOCK {ecosystem} {name} {version}\n"));
                                }
                            }
                        }
                    }
                }
            }
            self.match_cves(run_id, &machine, &combined).await;
        }
        let _ = self.store.finish_run(run_id, self.clock.now_secs());
    }

    fn machine_targets(&self) -> Vec<(String, String, i64, String)> {
        self.remote_machines
            .all()
            .unwrap_or_default()
            .into_iter()
            .map(|m| (m.machine, m.host, m.ssh_port, m.ssh_user))
            .collect()
    }

    /// Queries osv.dev for every lockfile dependency and records CVE findings.
    /// Lockfile rows come from the inventory the helper reports in `cve_locks=`.
    async fn match_cves(&self, run_id: i64, machine: &str, output: &str) {
        let packages: Vec<PackageRef> = output
            .lines()
            .filter(|line| line.starts_with("CVE_LOCK "))
            .filter_map(|line| {
                // Line shape: CVE_LOCK ecosystem name version
                let mut parts = line.split_whitespace();
                let (Some(_tag), Some(ecosystem), Some(name), Some(version)) =
                    (parts.next(), parts.next(), parts.next(), parts.next())
                else {
                    return None;
                };
                Some(PackageRef { ecosystem: ecosystem.to_owned(), name: name.to_owned(), version: version.to_owned() })
            })
            .collect();
        let (matchable, skipped) = cve_match::matchable(&packages);
        if skipped > 0 {
            let _ = self.store.record(run_id, &ScanFinding {
                machine: machine.to_owned(),
                check: "cve-scope".into(),
                status: "ok".into(),
                detail: format!("{skipped} apt/brew packages skipped (no osv.dev coverage)"),
            });
        }
        if matchable.is_empty() {
            return;
        }
        let body = cve_match::batch_body(&matchable);
        let Ok(answer) = self
            .http
            .post("https://api.osv.dev/v1/querybatch")
            .json(&body)
            .timeout(Duration::from_secs(60))
            .send()
            .await
        else {
            let _ = self.store.record(run_id, &ScanFinding {
                machine: machine.to_owned(),
                check: "cve_match".into(),
                status: "error".into(),
                detail: "osv.dev unreachable — CVE matching skipped this run".into(),
            });
            return;
        };
        #[derive(serde::Deserialize)]
        struct OsvBatchReply {
            #[serde(default)]
            results: Vec<cve_match::OsvBatchEntry>,
        }
        let Ok(reply) = answer.json::<OsvBatchReply>().await else {
            let _ = self.store.record(run_id, &ScanFinding {
                machine: machine.to_owned(),
                check: "cve_match".into(),
                status: "error".into(),
                detail: "osv.dev reply unreadable".into(),
            });
            return;
        };
        let entries = reply.results;
        let mut cve_total = 0usize;
        for (package, matches) in cve_match::parse_batch_reply(&entries, &matchable) {
            cve_total += matches.len();
            for cve in matches {
                let status = match cve.severity.as_str() {
                    "critical" | "high" => "fail",
                    "medium" | "unknown" => "warn",
                    _ => "warn",
                };
                let _ = self.store.record(run_id, &ScanFinding {
                    machine: machine.to_owned(),
                    check: format!("cve:{}", package.ecosystem),
                    status: status.into(),
                    detail: format!("{} {} {}: {} ({})", package.name, package.ecosystem, package.version, cve.id, cve.severity),
                });
            }
        }
        if cve_total == 0 {
            let _ = self.store.record(run_id, &ScanFinding {
                machine: machine.to_owned(),
                check: "cve_match".into(),
                status: "ok".into(),
                detail: format!("{} dependencies checked, no known CVEs", matchable.len()),
            });
        }
    }
}

/// Turns `KEY=VALUE` lines into findings with thresholds from the sweep Kurnia approved.
fn parse_output(machine: &str, output: &str) -> Vec<ScanFinding> {
    let mut values: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for line in output.lines() {
        if let Some((key, value)) = line.split_once('=') {
            values.insert(key.trim().to_owned(), value.trim().to_owned());
        }
    }
    let finding = |check: &str, status: &str, detail: String| ScanFinding {
        machine: machine.to_owned(),
        check: check.to_owned(),
        status: status.to_owned(),
        detail,
    };
    let mut out = Vec::new();
    match values.get("DISK_PCT").and_then(|v| v.parse::<i64>().ok()) {
        Some(pct @ 0..=80) => out.push(finding("disk", "ok", format!("{pct}% used"))),
        Some(pct @ 81..=90) => out.push(finding("disk", "warn", format!("{pct}% used — getting full"))),
        Some(pct) => out.push(finding("disk", "fail", format!("{pct}% used — almost full"))),
        None => out.push(finding("disk", "error", "no answer".into())),
    }
    match values.get("SSHD_PASSWORD").map(|v| v.to_lowercase()) {
        Some(v) if v == "no" => out.push(finding("sshd_password", "ok", "password auth off".into())),
        Some(v) if v == "yes" => out.push(finding("sshd_password", "fail", "password auth is ON".into())),
        Some(v) => out.push(finding("sshd_password", "warn", format!("unexpected value: {v}"))),
        None => out.push(finding("sshd_password", "error", "no answer".into())),
    }
    match values.get("SSHD_ROOT").map(|v| v.to_lowercase()) {
        Some(v) if v == "no" || v == "prohibit-password" => out.push(finding("sshd_root", "ok", format!("root login: {v}"))),
        Some(v) => out.push(finding("sshd_root", "warn", format!("root login: {v}"))),
        None => out.push(finding("sshd_root", "error", "no answer".into())),
    }
    if let Some(n) = values.get("LISTENERS").and_then(|v| v.parse::<i64>().ok()) {
        out.push(finding("listeners", "ok", format!("{n} listening sockets")));
    }
    match values.get("UPDATES_PENDING").and_then(|v| v.parse::<i64>().ok()) {
        Some(0) => out.push(finding("updates", "ok", "no pending updates".into())),
        Some(n) => out.push(finding("updates", "warn", format!("{n} pending updates"))),
        None => {}
    }
    if let Some(n) = values.get("PF_BLOCKLIST").and_then(|v| v.parse::<i64>().ok()) {
        out.push(finding("pf_blocklist", "ok", format!("{n} addresses banned")));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disk_thresholds_map_to_ok_warn_fail() {
        let out = parse_output("m", "DISK_PCT=50\nSSHD_PASSWORD=no\nSSHD_ROOT=no\nLISTENERS=7\nUPDATES_PENDING=0\nPF_BLOCKLIST=21\n");
        let statuses: Vec<(String, String)> = out.iter().map(|f| (f.check.clone(), f.status.clone())).collect();
        assert!(statuses.contains(&("disk".into(), "ok".into())));
        assert!(statuses.contains(&("sshd_password".into(), "ok".into())));
        assert!(statuses.contains(&("sshd_root".into(), "ok".into())));
        assert!(statuses.contains(&("updates".into(), "ok".into())));
        assert_eq!(out.len(), 6);
    }

    #[test]
    fn password_auth_on_is_a_fail_and_full_disk_is_a_fail() {
        let out = parse_output("m", "DISK_PCT=95\nSSHD_PASSWORD=yes\n");
        assert!(out.iter().any(|f| f.check == "disk" && f.status == "fail"));
        assert!(out.iter().any(|f| f.check == "sshd_password" && f.status == "fail"));
    }

    #[test]
    fn missing_answers_become_errors_not_crashes() {
        let out = parse_output("m", "DISK_PCT=");
        assert!(out.iter().any(|f| f.check == "disk" && f.status == "error"));
        assert!(out.iter().any(|f| f.check == "sshd_password" && f.status == "error"));
    }
}
