//! MetaService Parent SQLite storage layer: `root.sqlite3` (v36) and `security.sqlite3` (v2).

pub mod apps;
pub mod audit;
pub mod security_scan;
pub use security_scan::{MachineScanSummary, ScanFinding, ScanRun, SecurityScanStore};
pub mod auth;
pub mod bundles;
pub mod commands;
pub mod db;
pub mod enrollments;
pub mod gpu_booking;
pub mod jobs;
pub mod machine_settings;
pub mod machines;
pub mod mcp_store;
pub mod origins;
pub mod remote;
pub mod sandboxes_store;
pub mod security_store;
pub mod ssh_keys;
pub mod telemetry_store;

pub use apps::{AppFinish, AppInstallOutcome, AppPhase, AppRecord, AppStateStore};
pub use audit::{iso_utc, parse_iso_utc, AuditEntry, AuditStore};
pub use auth::{AdminRecord, AdminStore, PasswordHash, SessionRecord, SessionStore};
pub use bundles::{BundleError, BundleFile, BundleOverview, BundleRow, BundleStore, ChatAccessStore};
pub use commands::{BundleCommandKind, CommandRow, CommandStore, PromisedResources};
pub use db::{
    Database, DatabaseError, MigrationStep, Migrations, Row, SQLValue, SecurityDatabase, SqlValue,
};
pub use enrollments::{comparable_machine_name, EnrollmentError, EnrollmentStore};
pub use gpu_booking::{
    GpuBooking, GpuBookingError, GpuBookingRefusal, GpuBookingStore, GpuBookingSummary, GpuRoom,
};
pub use jobs::{JobLimits, JobNotice, JobState, JobSteps, NotificationPage, NotificationRow, NotificationStore};
pub use machine_settings::{MachineSettings, MachineSettingsStore};
pub use machines::{
    clean_cpu_text, AgentEndpoint, Capabilities, CoreType, DiskReport, EngineReport, FactsReport,
    GpuInfo, HardwareReport, HeartbeatRequest, HostProblem, MachineError, MachineStates,
    MachineStore, MachineSummary, SandboxBooking, SandboxEngine, SandboxFacts, SandboxTemplate,
    StoppedReasonReport, WorkloadAppSummary, WorkloadReport, WorkloadSummary,
};
pub use origins::{
    VmCreatedBy, VmOriginInput, VmOriginKind, VmOriginRead, VmOriginRecord, VmOriginSeal,
    VmOriginStore,
};
pub use remote::{RemoteKey, RemoteKeyStore, RemoteMachine, RemoteMachineStore, StoredMachine};
pub use ssh_keys::{
    ParsedSshKey, SshKeyError, SshKeyRecord, SshKeySnapshot, SshKeyState, SshKeyStore, SshdPhase,
    SshdProgress, MAX_KEYS_PER_VM,
};

/// Latest schema version in `root.sqlite3`.
pub const ROOT_SCHEMA_VERSION: i64 = 37;

/// Latest schema version in `security.sqlite3`.
pub const SECURITY_SCHEMA_VERSION: i64 = 2;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_versions_match_production() {
        assert_eq!(ROOT_SCHEMA_VERSION, Migrations::LATEST);
        assert_eq!(Migrations::LATEST, 37);
        assert_eq!(Migrations::STEP_COUNT, 36);
        assert_eq!(SECURITY_SCHEMA_VERSION, 2);
        assert_eq!(SecurityDatabase::LATEST, 2);
    }
}
