//! Background command follower loop and completion hooks for `WorkloadService`.

use super::service::{origin_from_params, WorkloadError, WorkloadService, ORIGIN_AT_PARAM, APP_PARAM};
use crate::agent_client::AgentCall;
use root_core::{HelperFailureText, JobState, JobVerdict, JobWatch, OrderFollowing};
use root_store::CommandRow;
use serde_json::Value;
use std::collections::HashMap;
use std::time::Duration;

impl WorkloadService {
    pub(crate) fn follow(&self, id: String, machine: String) {
        let svc = self.clone();
        tokio::spawn(async move {
            let mut silent: i64 = 0;
            loop {
                tokio::time::sleep(Duration::from_secs(OrderFollowing::POLL_SECONDS as u64)).await;
                let Ok(Some(row)) = svc.commands.get(&id) else {
                    return;
                };
                if JobState::is_final(&row.state) || svc.closed_by_watch(&row, silent) {
                    return;
                }
                let path = format!("/v1/commands/{id}");
                let Ok(reply) = svc.client.call(&machine, "GET", &path, AgentCall::default()).await else {
                    silent += 1;
                    continue;
                };
                silent = 0;
                if reply.status == 404 {
                    svc.lost(&id, JobState::FAILED, JobWatch::NEVER_RECEIVED_REASON);
                    return;
                }
                svc.note_step(&row, reply.json.as_ref());
                let state = reply.json.as_ref().and_then(|v| v.get("state")).and_then(|s| s.as_str());
                if let Some(st @ ("succeeded" | "failed")) = state {
                    let result = extract_string_map(reply.json.as_ref().and_then(|v| v.get("result")));
                    svc.done(&id, st, result);
                    return;
                }
            }
        });
    }

    fn note_step(&self, row: &CommandRow, body: Option<&Value>) {
        let Some(step) = body.and_then(|v| v.get("step")).and_then(|s| s.as_str()) else {
            return;
        };
        if row.step.as_deref() == Some(step) {
            return;
        }
        let _ = self.commands.set_step(&row.id, step, self.clock.now_secs());
    }

    fn closed_by_watch(&self, row: &CommandRow, silent_polls: i64) -> bool {
        let now = self.clock.now_secs();
        let created_at = row.created_epoch().unwrap_or(now);
        let verdict = JobWatch::verdict(&row.r#type, created_at, now, silent_polls, row.step.as_deref());
        match verdict {
            JobVerdict::KeepWaiting => false,
            JobVerdict::TimedOut { reason } => {
                self.lost(&row.id, JobState::TIMED_OUT, &reason);
                true
            }
            JobVerdict::LostContact { reason } => {
                self.lost(&row.id, JobState::LOST_CONTACT, &reason);
                true
            }
        }
    }

    fn done(&self, id: &str, state: &str, text: HashMap<String, String>) {
        if state == JobState::SUCCEEDED {
            if let Ok(Some(row)) = self.commands.get(id) {
                self.handle_succeeded(&row, &text);
            }
        }
        let cleaned = HelperFailureText::clean_result(&text);
        let _ = self.finish(id, state, &cleaned);
    }

    fn handle_succeeded(&self, row: &CommandRow, result: &HashMap<String, String>) {
        if row.r#type == "delete" {
            self.cleanup_deleted_vm(row);
            return;
        }
        if row.r#type == "create" {
            self.record_created_vm(row, result);
        }
    }

    fn cleanup_deleted_vm(&self, row: &CommandRow) {
        let Some(wl) = row.workload_id.as_deref() else {
            return;
        };
        let _ = self.ssh_keys.forget(wl, &row.machine);
        self.apps.forget(wl, &row.machine);
        let _ = self.origins.mark_deleted(&row.machine, wl, &row.actor, self.clock.now_secs());
    }

    fn record_created_vm(&self, row: &CommandRow, result: &HashMap<String, String>) {
        let Some(wl) = result.get("workload_id") else {
            return;
        };
        if let Some(origin) = origin_from_params(&row.params) {
            let created_at = row.params.get(ORIGIN_AT_PARAM).and_then(|v| v.parse::<i64>().ok());
            let _ = self.origins.record(&row.machine, wl, &origin, created_at, false);
        }
        if let Some(app) = row.params.get(APP_PARAM) {
            self.apps.created(app, &row.machine, wl);
        }
    }

    fn lost(&self, id: &str, state: &str, why: &str) {
        let mut res = HashMap::new();
        res.insert("error".to_owned(), why.to_owned());
        let _ = self.finish(id, state, &res);
    }

    pub(crate) fn finish(
        &self,
        id: &str,
        state: &str,
        result: &HashMap<String, String>,
    ) -> Result<(), WorkloadError> {
        let now = self.clock.now_secs();
        if !self.commands.update(id, state, Some(result), now)? {
            return Ok(());
        }
        let Some(row) = self.commands.get(id)? else {
            return Ok(());
        };
        self.settle_gpu_booking(&row, id, state, result);
        let mut detail = result.clone();
        detail.insert("command".to_owned(), id.to_owned());
        let action = format!("workload.{}_{state}", row.r#type);
        let _ = self.audit.record("root", &action, Some(&row.machine), &detail, now);
        Ok(())
    }

    fn settle_gpu_booking(
        &self,
        row: &CommandRow,
        id: &str,
        state: &str,
        result: &HashMap<String, String>,
    ) {
        if row.r#type == "create" && state == JobState::SUCCEEDED {
            if let Some(wl) = result.get("workload_id") {
                let _ = self.gpu_bookings.move_booking(&row.machine, id, wl);
            }
            return;
        }
        if row.r#type == "create" {
            let _ = self.gpu_bookings.release(&row.machine, id);
            return;
        }
        if row.r#type == "delete" && state == JobState::SUCCEEDED {
            if let Some(wl) = row.workload_id.as_deref() {
                let _ = self.gpu_bookings.release(&row.machine, wl);
            }
        }
    }
}

fn extract_string_map(value: Option<&Value>) -> HashMap<String, String> {
    let Some(Value::Object(map)) = value else {
        return HashMap::new();
    };
    map.iter()
        .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_owned())))
        .collect()
}
