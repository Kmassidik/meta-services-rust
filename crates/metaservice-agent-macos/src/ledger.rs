//! Idempotent command ledger persisted in `commands.json`.

use std::collections::HashMap;
use chrono::Utc;
use crate::models::CommandRecord;

pub const MAX_LEDGER_ENTRIES: usize = 512;

#[derive(Debug, Default, Clone)]
pub struct CommandLedger {
    records: HashMap<String, CommandRecord>,
}

impl CommandLedger {
    pub fn from_vec(list: Vec<CommandRecord>) -> Self {
        let mut records = HashMap::with_capacity(list.len());
        for rec in list {
            records.insert(rec.id.clone(), rec);
        }
        Self { records }
    }

    pub fn to_vec(&self) -> Vec<CommandRecord> {
        let mut list: Vec<CommandRecord> = self.records.values().cloned().collect();
        list.sort_by(|a, b| a.created_at.cmp(&b.created_at));
        list
    }

    pub fn get(&self, id: &str) -> Option<&CommandRecord> {
        self.records.get(id)
    }

    pub fn begin(&mut self, id: String, action: &str, workload_id: Option<String>) -> CommandRecord {
        if let Some(existing) = self.records.get(&id) {
            return existing.clone();
        }
        let now = Utc::now().to_rfc3339();
        let rec = CommandRecord {
            id: id.clone(),
            action: action.to_string(),
            status: "running".to_string(),
            workload_id,
            message: None,
            created_at: now.clone(),
            updated_at: now,
        };
        self.records.insert(id, rec.clone());
        self.prune_if_needed();
        rec
    }

    pub fn finish(&mut self, id: &str, status: &str, message: Option<String>) -> Option<CommandRecord> {
        let rec = self.records.get_mut(id)?;
        rec.status = status.to_string();
        rec.message = message;
        rec.updated_at = Utc::now().to_rfc3339();
        Some(rec.clone())
    }

    fn prune_if_needed(&mut self) {
        if self.records.len() <= MAX_LEDGER_ENTRIES {
            return;
        }
        let mut ordered: Vec<(String, String)> = self
            .records
            .iter()
            .map(|(k, v)| (k.clone(), v.created_at.clone()))
            .collect();
        ordered.sort_by(|a, b| a.1.cmp(&b.1));
        let remove_count = self.records.len() - MAX_LEDGER_ENTRIES;
        for (id, _) in ordered.into_iter().take(remove_count) {
            self.records.remove(&id);
        }
    }
}
