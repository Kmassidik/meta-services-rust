//! Periodic cleanup of finished commands and notifications older than 30 days (`Jobs/JobMaintenance.swift`).

use ms_core::Clock;
use root_store::{Database, NotificationStore, SqlValue};
use std::sync::Arc;
use std::time::Duration;
use tokio::task::JoinHandle;

pub const EVERY_SECONDS: u64 = 6 * 3_600;
pub const KEEP_DAYS: i64 = 30;
const SECONDS_PER_DAY: i64 = 86_400;

#[derive(Clone)]
pub struct JobMaintenance {
    database: Database,
    notifications: NotificationStore,
    clock: Arc<dyn Clock>,
}

impl JobMaintenance {
    pub fn new(database: Database, notifications: NotificationStore, clock: Arc<dyn Clock>) -> Self {
        Self { database, notifications, clock }
    }

    /// Runs one prune pass immediately, removing finished commands and notifications older than 30 days.
    pub fn prune_once(&self) {
        let now = self.clock.now_secs();
        let cutoff = now - KEEP_DAYS * SECONDS_PER_DAY;
        let pruned_cmds = self.database.execute(
            "DELETE FROM commands WHERE finished_at IS NOT NULL AND finished_at < ?",
            &[SqlValue::Int(cutoff)],
        );
        if let Err(err) = pruned_cmds {
            eprintln!("metaservice-root: job cleanup failed: {err}");
        }
        if let Err(err) = self.notifications.prune(now) {
            eprintln!("metaservice-root: notification cleanup failed: {err}");
        }
    }

    /// Spawns the background loop: prunes once at start, then every 6 hours.
    pub fn start(self) -> JoinHandle<()> {
        tokio::spawn(async move {
            loop {
                self.prune_once();
                tokio::time::sleep(Duration::from_secs(EVERY_SECONDS)).await;
            }
        })
    }
}
