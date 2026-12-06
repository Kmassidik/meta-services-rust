//! Workloads, commands, and GPU check module (`Workloads/`).

pub mod follower;
pub mod gpu_check;
pub mod routes;
pub mod service;

pub use gpu_check::{router as gpu_check_router, GpuCheckService};
pub use routes::router;
pub use service::{WorkloadAction, WorkloadError, WorkloadParts, WorkloadService};
