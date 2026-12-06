//! Unowned external services discovery and lifecycle (`ExternalServices/`).

pub mod routes;
pub mod service;

pub use routes::router;
pub use service::{
    is_valid_external_id, ExternalAction, ExternalServiceList, ExternalServiceRecord,
    ExternalServiceWarning, ExternalServicesService,
};
