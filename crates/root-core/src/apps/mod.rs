//! Post-boot VM app catalog, installation state records, and helper outcome parsing (`Apps/`).

pub mod app_catalog;
pub mod app_install_outcome;
pub mod app_record;

pub use app_catalog::AppCatalog;
pub use app_install_outcome::AppInstallOutcome;
pub use app_record::{AppPhase, AppRecord};
