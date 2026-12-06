//! Per-VM app installation module (`Apps/`).

pub mod routes;
pub mod service;

pub use routes::router;
pub use service::{AppService, AppView, APP_CALL_TIMEOUT_SECONDS};
