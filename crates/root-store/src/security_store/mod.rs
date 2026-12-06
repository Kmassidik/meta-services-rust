//! Security SQLite stores: `SecurityStore` (`security.sqlite3` v2) and `SecurityNotifierStore` (`root.sqlite3`).

pub mod events_query;
pub mod ingest;
pub mod models;
pub mod notifier_store;
pub mod queries;
pub mod replies;

pub use events_query::escape_like_pattern;
pub use ingest::{
    migrate_security_db, migrate_security_up_to, security_db_path_beside, SecurityStore,
};
pub use models::{
    SecurityBaseline, SecurityEventType, SecurityHelperEvent, SecurityMachineState, SecurityPull,
    SecurityQuery, SecurityRange, SecurityStoreError, SecurityTime, SecurityWindow, BUCKET_MINUTES,
    BUCKET_RETENTION_DAYS, DEFAULT_EVENTS_PAGE_SIZE, FUTURE_SLACK_SECONDS, MAX_BLOCKED_ROWS,
    MAX_EVENTS_PAGE_SIZE, RETENTION_DAYS, RETENTION_EVERY_SECONDS, SECURITY_DB_FILENAME,
    SECURITY_SCHEMA_VERSION, TOP_ROWS_LIMIT,
};
pub use notifier_store::{
    evaluate_security_alerts, SecurityAlert, SecurityNotifierStore, SECURITY_HOURLY_THRESHOLD,
    SECURITY_NOTIFY_KIND, SECURITY_NOTIFY_RECIPIENT,
};
pub use replies::{
    bans_in_force, SecurityBlockCandidate, SecurityBlockedRow, SecurityBucketRow, SecurityDailyRow,
    SecurityEventRow, SecurityEventsReply, SecurityMachineLine, SecurityOverviewReply,
    SecurityTopRow, SecurityWatchedMachine,
};
