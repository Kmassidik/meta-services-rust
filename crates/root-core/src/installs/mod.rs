//! Machine installation checks, steps, settings, and patches (`Installs/`).

pub mod computer_checks;
pub mod install_step;
pub mod machine_settings;
pub mod machine_settings_patch;

pub use computer_checks::{ComputerChecks, InstallOffer, Requirement};
pub use install_step::{InstallState, InstallStep};
pub use machine_settings::MachineSettings;
pub use machine_settings_patch::MachineSettingsPatch;
