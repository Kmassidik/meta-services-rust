//! Per-machine operator configuration (`MachineSettings`): reserves, allowances, VM defaults, and SSH jump.

use crate::machines::requests::Capabilities;
use crate::ssh_keys::SshConnect;
use crate::strict::{InputError, StrictObject};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::ops::RangeInclusive;
use std::sync::OnceLock;

pub(crate) fn label_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\A[a-z0-9][a-z0-9-]{0,29}\z").expect("label regex"))
}

pub(crate) fn subdomain_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\A[a-z0-9][a-z0-9-]{0,30}\z").expect("subdomain regex"))
}

pub(crate) fn vm_image_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\A[a-z0-9][a-z0-9._:/-]{0,127}\z").expect("vm image regex"))
}

pub(crate) fn ai_model_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\A[A-Za-z0-9][A-Za-z0-9._:/-]{0,99}\z").expect("ai model regex"))
}

fn default_profile() -> String {
    "custom".to_string()
}

fn default_true() -> bool {
    true
}

/// Operator settings stored alongside a machine (supports both `snake_case` and legacy `camelCase` JSON).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineSettings {
    #[serde(default = "default_profile")]
    pub profile: String,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub notes: String,
    #[serde(default, alias = "ramReserveMb")]
    pub ram_reserve_mb: Option<i64>,
    #[serde(default, alias = "diskReserveGb")]
    pub disk_reserve_gb: Option<i64>,
    #[serde(default, alias = "ramAllowanceMb")]
    pub ram_allowance_mb: Option<i64>,
    #[serde(default, alias = "diskAllowanceGb")]
    pub disk_allowance_gb: Option<i64>,
    #[serde(default = "default_true", alias = "allowGpu")]
    pub allow_gpu: bool,
    #[serde(default, alias = "vmCpu")]
    pub vm_cpu: Option<i64>,
    #[serde(default, alias = "vmRamMb")]
    pub vm_ram_mb: Option<i64>,
    #[serde(default, alias = "vmDiskGb")]
    pub vm_disk_gb: Option<i64>,
    #[serde(default, alias = "vmImage")]
    pub vm_image: Option<String>,
    #[serde(default, alias = "vmMaxRunning")]
    pub vm_max_running: Option<i64>,
    #[serde(default)]
    pub subdomain: Option<String>,
    #[serde(default, alias = "publicChat")]
    pub public_chat: bool,
    #[serde(default, alias = "aiModel")]
    pub ai_model: Option<String>,
    #[serde(default, alias = "sshJump")]
    pub ssh_jump: Option<String>,
}

impl Default for MachineSettings {
    fn default() -> Self {
        Self {
            profile: default_profile(),
            labels: Vec::new(),
            notes: String::new(),
            ram_reserve_mb: None,
            disk_reserve_gb: None,
            ram_allowance_mb: None,
            disk_allowance_gb: None,
            allow_gpu: true,
            vm_cpu: None,
            vm_ram_mb: None,
            vm_disk_gb: None,
            vm_image: None,
            vm_max_running: None,
            subdomain: None,
            public_chat: false,
            ai_model: None,
            ssh_jump: None,
        }
    }
}

impl MachineSettings {
    pub const PROFILES: [&'static str; 5] = [
        "apple-silicon-mac",
        "linux-x86",
        "linux-arm",
        "gpu-box",
        "custom",
    ];
    pub const MAX_LABELS: usize = 8;
    pub const FIELDS: [&'static str; 17] = [
        "profile",
        "labels",
        "notes",
        "ram_reserve_mb",
        "disk_reserve_gb",
        "ram_allowance_mb",
        "disk_allowance_gb",
        "allow_gpu",
        "vm_cpu",
        "vm_ram_mb",
        "vm_disk_gb",
        "vm_image",
        "vm_max_running",
        "subdomain",
        "public_chat",
        "ai_model",
        "ssh_jump",
    ];

    pub(crate) const MAX_NOTES: usize = 300;
    pub(crate) const MAX_LABEL_LEN: usize = 30;
    pub(crate) const MAX_SUBDOMAIN_LEN: usize = 31;
    pub(crate) const MAX_IMAGE_LEN: usize = 128;
    pub(crate) const MAX_MODEL_LEN: usize = 100;
    pub(crate) const RAM_RESERVE_RANGE: RangeInclusive<i64> = 0..=10_000_000;
    pub(crate) const DISK_RESERVE_RANGE: RangeInclusive<i64> = 0..=10_000_000;
    pub(crate) const RAM_ALLOWANCE_RANGE: RangeInclusive<i64> = 512..=10_000_000;
    pub(crate) const DISK_ALLOWANCE_RANGE: RangeInclusive<i64> = 1..=10_000_000;
    pub(crate) const VM_CPU_RANGE: RangeInclusive<i64> = 1..=64;
    pub(crate) const VM_RAM_RANGE: RangeInclusive<i64> = 512..=1_048_576;
    pub(crate) const VM_DISK_RANGE: RangeInclusive<i64> = 1..=100_000;
    pub(crate) const VM_MAX_RUNNING_RANGE: RangeInclusive<i64> = 1..=1000;

    pub fn limiting(&self, capabilities: Option<&Capabilities>) -> Option<Capabilities> {
        let caps = capabilities?;
        if self.allow_gpu {
            return Some(caps.clone());
        }
        let mut masked = caps.clone();
        masked.gpu_in_vm = false;
        masked.gpu_in_container = false;
        Some(masked)
    }

    pub fn is_full(&self, running: i64) -> bool {
        self.vm_max_running.map_or(false, |max| running >= max)
    }

    pub fn from_strict(object: &StrictObject) -> Result<Self, InputError> {
        let profile = if object.has("profile") {
            object.choice("profile", &Self::PROFILES)?
        } else {
            default_profile()
        };
        let labels = if object.has("labels") {
            object.strings("labels", Self::MAX_LABELS, label_regex(), Self::MAX_LABEL_LEN)?
        } else {
            Vec::new()
        };
        ensure_unique_labels(&labels)?;
        let settings = Self {
            profile,
            labels,
            notes: object.optional_string("notes", Self::MAX_NOTES)?.unwrap_or_default(),
            ram_reserve_mb: opt_int(object, "ram_reserve_mb", Self::RAM_RESERVE_RANGE)?,
            disk_reserve_gb: opt_int(object, "disk_reserve_gb", Self::DISK_RESERVE_RANGE)?,
            ram_allowance_mb: opt_int(object, "ram_allowance_mb", Self::RAM_ALLOWANCE_RANGE)?,
            disk_allowance_gb: opt_int(object, "disk_allowance_gb", Self::DISK_ALLOWANCE_RANGE)?,
            allow_gpu: if object.has("allow_gpu") {
                object.bool("allow_gpu")?
            } else {
                true
            },
            vm_cpu: opt_int(object, "vm_cpu", Self::VM_CPU_RANGE)?,
            vm_ram_mb: opt_int(object, "vm_ram_mb", Self::VM_RAM_RANGE)?,
            vm_disk_gb: opt_int(object, "vm_disk_gb", Self::VM_DISK_RANGE)?,
            vm_image: opt_pat_str(object, "vm_image", vm_image_regex(), Self::MAX_IMAGE_LEN)?,
            vm_max_running: opt_int(object, "vm_max_running", Self::VM_MAX_RUNNING_RANGE)?,
            subdomain: opt_pat_str(object, "subdomain", subdomain_regex(), Self::MAX_SUBDOMAIN_LEN)?,
            public_chat: if object.has("public_chat") {
                object.bool("public_chat")?
            } else {
                false
            },
            ai_model: opt_pat_str(object, "ai_model", ai_model_regex(), Self::MAX_MODEL_LEN)?,
            ssh_jump: if object.has("ssh_jump") {
                Some(Self::checked_jump(&object.string(
                    "ssh_jump",
                    None,
                    1,
                    SshConnect::MAX_JUMP_CHARACTERS,
                )?)?)
            } else {
                None
            },
        };
        settings.check_reserves()?;
        Ok(settings)
    }

    pub(crate) fn checked_jump(text: &str) -> Result<String, InputError> {
        if !SshConnect::is_valid_jump(text) {
            return Err(InputError::new(
                "ssh_jump must look like user@host or user@host:port",
            ));
        }
        Ok(text.to_string())
    }

    pub(crate) fn check_reserves(&self) -> Result<(), InputError> {
        if reserve_reaches_allowance(self.ram_reserve_mb, self.ram_allowance_mb) {
            return Err(InputError::new(
                "the memory kept free must be smaller than the most it may use",
            ));
        }
        if reserve_reaches_allowance(self.disk_reserve_gb, self.disk_allowance_gb) {
            return Err(InputError::new(
                "the disk kept free must be smaller than the most it may use",
            ));
        }
        Ok(())
    }
}

pub(crate) fn ensure_unique_labels(labels: &[String]) -> Result<(), InputError> {
    let unique: HashSet<&str> = labels.iter().map(String::as_str).collect();
    if unique.len() != labels.len() {
        return Err(InputError::new("labels must be different from each other"));
    }
    Ok(())
}

fn reserve_reaches_allowance(reserve: Option<i64>, allowance: Option<i64>) -> bool {
    matches!((reserve, allowance), (Some(r), Some(a)) if r >= a)
}

fn opt_int(
    object: &StrictObject,
    key: &str,
    range: RangeInclusive<i64>,
) -> Result<Option<i64>, InputError> {
    if !object.has(key) {
        return Ok(None);
    }
    object.int(key, range).map(Some)
}

fn opt_pat_str(
    object: &StrictObject,
    key: &str,
    pattern: &Regex,
    max_len: usize,
) -> Result<Option<String>, InputError> {
    if !object.has(key) {
        return Ok(None);
    }
    object.string(key, Some(pattern), 1, max_len).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn parse_settings(val: Value) -> Result<MachineSettings, InputError> {
        let obj = StrictObject::from_value(&val, &MachineSettings::FIELDS)?;
        MachineSettings::from_strict(&obj)
    }

    #[test]
    fn settings_defaults_and_full_parse() {
        let bare = parse_settings(json!({})).unwrap();
        assert_eq!(bare, MachineSettings::default());
        assert!(bare.allow_gpu);
        assert!(!bare.public_chat);

        let full = parse_settings(json!({
            "profile": "gpu-box",
            "labels": ["office", "gpu"],
            "notes": "under the desk",
            "ram_reserve_mb": 4096,
            "disk_reserve_gb": 30,
            "ram_allowance_mb": 65536,
            "disk_allowance_gb": 900,
            "allow_gpu": false,
            "vm_cpu": 4,
            "vm_ram_mb": 8192,
            "vm_disk_gb": 60,
            "vm_image": "images:ubuntu/24.04",
            "vm_max_running": 6,
            "subdomain": "dgx1",
            "public_chat": true,
            "ai_model": "anthropic/claude-sonnet-5",
            "ssh_jump": "you@203.0.113.7:2222"
        }))
        .unwrap();
        assert_eq!(full.ssh_jump.as_deref(), Some("you@203.0.113.7:2222"));
        assert!(!full.allow_gpu);
        assert!(full.public_chat);
    }

    #[test]
    fn odd_settings_are_refused() {
        let bad_cases = [
            json!({"profile": "toaster"}),
            json!({"labels": ["Has Space"]}),
            json!({"labels": ["a", "a"]}),
            json!({"labels": (0..9).map(|i| format!("l{i}")).collect::<Vec<_>>()}),
            json!({"labels": "office"}),
            json!({"notes": "x".repeat(301)}),
            json!({"ram_allowance_mb": 100}),
            json!({"ram_reserve_mb": 8192, "ram_allowance_mb": 4096}),
            json!({"disk_reserve_gb": 100, "disk_allowance_gb": 100}),
            json!({"vm_cpu": 0}),
            json!({"vm_cpu": 65}),
            json!({"vm_ram_mb": 100}),
            json!({"vm_max_running": 0}),
            json!({"vm_image": "--privileged"}),
            json!({"subdomain": "a.b"}),
            json!({"subdomain": "Mac1"}),
            json!({"ai_model": "my model"}),
            json!({"allow_gpu": "no"}),
            json!({"ssh_jump": "203.0.113.7"}),
            json!({"public_chat": 1}),
        ];
        for bad in bad_cases {
            assert!(parse_settings(bad.clone()).is_err(), "{bad}");
        }
    }

    #[test]
    fn limiting_gpu_and_is_full() {
        let all = Capabilities::basic(true, true, true, true);
        assert_eq!(
            MachineSettings { allow_gpu: true, ..Default::default() }.limiting(Some(&all)),
            Some(all.clone())
        );
        assert_eq!(
            MachineSettings { allow_gpu: false, ..Default::default() }.limiting(Some(&all)),
            Some(Capabilities::basic(true, true, false, false))
        );
        assert_eq!(
            MachineSettings { allow_gpu: false, ..Default::default() }.limiting(None),
            None
        );

        let capped = MachineSettings {
            vm_max_running: Some(2),
            ..Default::default()
        };
        assert!(!capped.is_full(1));
        assert!(capped.is_full(2));
        assert!(capped.is_full(5));
        assert!(!MachineSettings::default().is_full(1000));
    }
}
