//! Machine domain models, heartbeat/request parsers, placement rules, and display names.

pub mod display_name;
pub mod gpu_check_reply;
pub mod hardware;
pub mod machine_state;
pub mod order_following;
pub mod placement;
pub mod requests;
pub mod ruvio_status;
pub mod sandbox_facts;
pub mod stopped_reason;

pub use display_name::{CpuModelText, HelperFailureText, LocalMachineName, MachineDisplayName};
pub use gpu_check_reply::GpuCheckReply;
pub use hardware::{CoreType, Disk, EngineReport, HardwareReport};
pub use machine_state::{MachineState, MachineStates};
pub use order_following::OrderFollowing;
pub use placement::{Placement, PlacementError, PlacementMachine, PlacementRefusal, PlacementWish};
pub use requests::{
    Capabilities, ConfirmRequest, CreateEnrollmentRequest, CreateWorkloadOperatorRequest,
    EnrollRequest, FactsReport, GpuInfo, HeartbeatRequest, HostProblem, WorkloadReport,
};
pub use ruvio_status::{BundleCommandKind, RuvioState, RuvioStatus};
pub use sandbox_facts::{SandboxBooking, SandboxEngine, SandboxFacts, SandboxTemplate};
pub use stopped_reason::StoppedReasonReport;
