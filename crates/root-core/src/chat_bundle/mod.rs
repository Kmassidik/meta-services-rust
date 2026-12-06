//! Chat bundle archive filenames, auto-pin schedule, and static UI path rules (`ChatBundle/`).

pub mod bundle_file;
pub mod bundle_schedule;
pub mod static_path;

pub use bundle_file::BundleFile;
pub use bundle_schedule::{BundleCommandFacts, BundleSchedule};
pub use static_path::StaticPath;
