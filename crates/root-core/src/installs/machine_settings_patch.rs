//! Partial updates (`MachineSettingsPatch`) to a machine's settings after registration.

use crate::installs::machine_settings::{
    ai_model_regex, ensure_unique_labels, label_regex, subdomain_regex, vm_image_regex,
    MachineSettings,
};
use crate::machines::display_name::MachineDisplayName;
use crate::ssh_keys::SshConnect;
use crate::strict::{InputError, StrictObject};
use std::ops::RangeInclusive;

/// Validated partial patch for `PATCH /api/machines/{id}/settings`.
#[derive(Debug, Clone)]
pub struct MachineSettingsPatch {
    pub name: Option<String>,
    pub changed: Vec<String>,
    object: StrictObject,
}

impl MachineSettingsPatch {
    pub const FIELDS: [&'static str; 16] = [
        "name",
        "labels",
        "notes",
        "allow_gpu",
        "ram_reserve_mb",
        "disk_reserve_gb",
        "ram_allowance_mb",
        "disk_allowance_gb",
        "vm_max_running",
        "vm_cpu",
        "vm_ram_mb",
        "vm_disk_gb",
        "vm_image",
        "subdomain",
        "ai_model",
        "ssh_jump",
    ];
    const NEVER_EMPTY: [&'static str; 4] = ["name", "labels", "notes", "allow_gpu"];

    pub fn parse(body: &[u8]) -> Result<Self, InputError> {
        let parsed = StrictObject::from_slice(body, &Self::FIELDS)?;
        if let Some(key) = Self::NEVER_EMPTY.iter().find(|&&k| parsed.is_null(k)) {
            return Err(InputError::new(format!("{key} cannot be empty")));
        }
        let changed = parsed.keys();
        if changed.is_empty() {
            return Err(InputError::new("say at least one thing to change"));
        }
        let name = if parsed.has("name") {
            let raw = parsed.string("name", None, 1, MachineDisplayName::MAX_LENGTH * 2)?;
            Some(MachineDisplayName::checked(&raw)?)
        } else {
            None
        };
        let patch = Self {
            name,
            changed,
            object: parsed,
        };
        let _ = patch.applying(&MachineSettings::default())?;
        Ok(patch)
    }

    pub fn applying(&self, current: &MachineSettings) -> Result<MachineSettings, InputError> {
        let mut next = current.clone();
        self.change_texts(&mut next)?;
        self.change_limits(&mut next)?;
        self.change_vm_defaults(&mut next)?;
        next.check_reserves()?;
        Ok(next)
    }

    fn change_texts(&self, settings: &mut MachineSettings) -> Result<(), InputError> {
        if self.object.has("labels") {
            settings.labels = self.object.strings(
                "labels",
                MachineSettings::MAX_LABELS,
                label_regex(),
                MachineSettings::MAX_LABEL_LEN,
            )?;
            ensure_unique_labels(&settings.labels)?;
        }
        if self.object.has("notes") {
            settings.notes = self.object.simple_string("notes", MachineSettings::MAX_NOTES)?;
        }
        if self.object.has("allow_gpu") {
            settings.allow_gpu = self.object.bool("allow_gpu")?;
        }
        self.change_opt(&mut settings.subdomain, "subdomain", || {
            self.object.string(
                "subdomain",
                Some(subdomain_regex()),
                1,
                MachineSettings::MAX_SUBDOMAIN_LEN,
            )
        })?;
        self.change_opt(&mut settings.ssh_jump, "ssh_jump", || {
            let raw = self.object.string("ssh_jump", None, 1, SshConnect::MAX_JUMP_CHARACTERS)?;
            MachineSettings::checked_jump(&raw)
        })?;
        self.change_opt(&mut settings.ai_model, "ai_model", || {
            self.object.string(
                "ai_model",
                Some(ai_model_regex()),
                1,
                MachineSettings::MAX_MODEL_LEN,
            )
        })?;
        Ok(())
    }

    fn change_limits(&self, settings: &mut MachineSettings) -> Result<(), InputError> {
        self.change_number(
            &mut settings.ram_reserve_mb,
            "ram_reserve_mb",
            MachineSettings::RAM_RESERVE_RANGE,
        )?;
        self.change_number(
            &mut settings.disk_reserve_gb,
            "disk_reserve_gb",
            MachineSettings::DISK_RESERVE_RANGE,
        )?;
        self.change_number(
            &mut settings.ram_allowance_mb,
            "ram_allowance_mb",
            MachineSettings::RAM_ALLOWANCE_RANGE,
        )?;
        self.change_number(
            &mut settings.disk_allowance_gb,
            "disk_allowance_gb",
            MachineSettings::DISK_ALLOWANCE_RANGE,
        )?;
        self.change_number(
            &mut settings.vm_max_running,
            "vm_max_running",
            MachineSettings::VM_MAX_RUNNING_RANGE,
        )?;
        Ok(())
    }

    fn change_vm_defaults(&self, settings: &mut MachineSettings) -> Result<(), InputError> {
        self.change_number(&mut settings.vm_cpu, "vm_cpu", MachineSettings::VM_CPU_RANGE)?;
        self.change_number(&mut settings.vm_ram_mb, "vm_ram_mb", MachineSettings::VM_RAM_RANGE)?;
        self.change_number(&mut settings.vm_disk_gb, "vm_disk_gb", MachineSettings::VM_DISK_RANGE)?;
        self.change_opt(&mut settings.vm_image, "vm_image", || {
            self.object.string(
                "vm_image",
                Some(vm_image_regex()),
                1,
                MachineSettings::MAX_IMAGE_LEN,
            )
        })?;
        Ok(())
    }

    fn change_number(
        &self,
        target: &mut Option<i64>,
        key: &str,
        range: RangeInclusive<i64>,
    ) -> Result<(), InputError> {
        self.change_opt(target, key, || self.object.int(key, range))
    }

    fn change_opt<V, F>(&self, target: &mut Option<V>, key: &str, read: F) -> Result<(), InputError>
    where
        F: FnOnce() -> Result<V, InputError>,
    {
        if self.object.is_null(key) {
            *target = None;
        }
        if self.object.has(key) {
            *target = Some(read()?);
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "machine_settings_patch_tests.rs"]
mod tests;
