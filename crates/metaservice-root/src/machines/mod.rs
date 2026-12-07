//! Operator-facing machine routes (`Root/Machines/OperatorRoutes.swift`).

pub mod api_error;
pub mod leave;
pub mod operator_routes;

pub use api_error::ApiError;
pub use operator_routes::{
    enrich_machine_summary, operator_read_router, operator_router, operator_write_router,
    NoRemovalHooks, OperatorService,
};
