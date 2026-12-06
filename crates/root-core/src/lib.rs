//! Pure MetaService Parent domain logic: auth, network, origins, machines, placement, installs,
//! jobs, chat bundles, GPU booking, CPU settings, images, apps, SSH keys, join-share, and updates.

pub use ms_core::CONTRACT_VERSION;

pub mod apps;
pub mod auth;
pub mod chat_bundle;
pub mod cpu_settings;
pub mod gpu_limit;
pub mod images;
pub mod installs;
pub mod jobs;
pub mod join_share;
pub mod machines;
pub mod net;
pub mod origins;
pub mod remote;
pub mod ssh_keys;
pub mod strict;
pub mod untrusted_text;
pub mod update;

pub use apps::{AppCatalog, AppInstallOutcome, AppPhase, AppRecord};
pub use auth::{ClientAddress, Cookies, OperatorGate, Origin, PasswordHash};
pub use chat_bundle::{BundleCommandFacts, BundleFile, BundleSchedule, StaticPath};
pub use cpu_settings::CpuSettings;
pub use gpu_limit::{GpuBooking, GpuBookingRefusal, GpuBookingSummary, GpuRoom};
pub use images::{
    HelperCreateBody, HelperImage, HelperImagesAnswer, ImageCatalog, ImageChoiceError, ImageEntry,
    ImageState, MachineImage, MachineImagesReply,
};
pub use installs::{
    ComputerChecks, InstallOffer, InstallState, InstallStep, MachineSettings, MachineSettingsPatch,
    Requirement,
};
pub use jobs::{
    JobLimits, JobNotice, JobState, JobSteps, JobVerdict, JobWatch, NotificationMark,
    NotificationQuery, NotificationQueryRefused,
};
pub use join_share::{JoinShareCall, JoinShareMatch, JoinShareRules};
pub use machines::{
    BundleCommandKind, Capabilities, ConfirmRequest, CoreType, CpuModelText,
    CreateEnrollmentRequest, CreateWorkloadOperatorRequest, Disk, EngineReport, EnrollRequest,
    FactsReport, GpuCheckReply, GpuInfo, HardwareReport, HeartbeatRequest, HelperFailureText,
    HostProblem, LocalMachineName, MachineDisplayName, MachineState, MachineStates, OrderFollowing,
    Placement, PlacementError, PlacementMachine, PlacementRefusal, PlacementWish, RuvioState,
    RuvioStatus, SandboxBooking, SandboxEngine, SandboxFacts, SandboxTemplate, StoppedReasonReport,
    WorkloadReport,
};
pub use net::{IPv4, Ipv4, LocalAddresses};
pub use origins::{VmCreatedBy, VmOriginInput, VmOriginKind, VmOriginRecord, VmOriginSeal};
pub use ssh_keys::{ParsedSshKey, SshApplyOutcome, SshConnect, SshKeyRules, SshdPhase, SshdProgress};
pub use strict::{Ids, InputError, Shell, StrictObject};
pub use untrusted_text::UntrustedText;
pub use update::{
    AgentBuild, BuildHashCache, HelperUpdate, HelperUpdateOwner, HelperUpdateResult,
    HelperUpdateRules, HelperUpdateScript, HelperUpdateScriptError,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reexports_contract_version() {
        assert_eq!(CONTRACT_VERSION, "1.3.0");
    }
}
