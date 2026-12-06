//! Sandboxes SQLite stores: `TeamStore`, `ApiKeyStore`, `SandboxStore`, `SandboxUsageStore`, and `SandboxPortStore`.

pub mod api_key_store;
pub mod models;
pub mod records;
pub mod sandbox_port_store;
pub mod sandbox_store;
pub mod sandbox_usage_store;
pub mod team_store;

pub use api_key_store::{
    ApiKeyAuthError, ApiKeyParts, ApiKeyRecord, ApiKeyRefusal, ApiKeyRules, ApiKeyStore,
    IssuedApiKey, StoredApiKey, API_KEY_MARKER, API_KEY_PREFIX_CHARS, API_KEY_SECRET_BYTES,
    API_KEY_SECRET_CHARS, API_KEY_TOTAL_CHARS, REVOKED_KEY_CODE, UNKNOWN_KEY_CODE,
};
pub use models::{
    NewSandbox, SandboxEndReason, SandboxRecord, SandboxShape, SandboxState, SandboxStoreError,
    TeamLimitReason, TeamLimitRefusal, TeamLimits, TeamRecord, TeamUsage,
};
pub use sandbox_port_store::{SandboxPortRecord, SandboxPortStore, MAX_PORT, MIN_PORT};
pub use sandbox_store::SandboxStore;
pub use sandbox_usage_store::{
    DailySandboxUsage, SandboxUsageRow, SandboxUsageStore, SandboxUsageTotals, TeamUsageTotals,
};
pub use team_store::{TeamStore, DEFAULT_TEAM_ID, DEFAULT_TEAM_NAME};
