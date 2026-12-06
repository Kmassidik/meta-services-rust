//! VM processor topology/type/flags and container CPU limit rules (`CpuSettings/CpuSettings.swift`).

use crate::machines::{Capabilities, PlacementRefusal, PlacementWish};
use crate::strict::{InputError, StrictObject};
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::ops::RangeInclusive;
use std::sync::OnceLock;

const PERCENT_PER_CORE: i64 = 100;
const MAX_MODELS: usize = 64;
const MAX_MODEL_LENGTH: usize = 40;
const MAX_FLAGS: usize = 8;
const MISSING_CODE: &str = "missing_capability";

fn cpu_model_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\A[A-Za-z0-9][A-Za-z0-9._-]{0,39}\z").expect("cpu model regex"))
}

/// Pure rules for helper CPU offers, workload create CPU settings, and placement refusals.
pub struct CpuSettings;

impl CpuSettings {
    pub const HOST_MODEL: &'static str = "host";
    pub const FLAG_NAMES: [&'static str; 2] = ["nested-virt", "aes"];
    pub const ALLOWED_SOCKETS: RangeInclusive<i64> = 1..=8;
    pub const ALLOWED_LIMIT_PERCENT: RangeInclusive<i64> = 10..=6400;
    const FLAG_VALUES: [&'static str; 2] = ["on", "off"];

    pub fn default_models() -> Vec<String> {
        vec![Self::HOST_MODEL.to_string()]
    }

    pub(crate) fn offered_models(capabilities: &StrictObject) -> Result<Vec<String>, InputError> {
        let models = capabilities.strings(
            "cpu_models",
            MAX_MODELS,
            cpu_model_regex(),
            MAX_MODEL_LENGTH,
        )?;
        let unique: HashSet<&str> = models.iter().map(String::as_str).collect();
        if unique.len() != models.len() {
            return Err(InputError::new(
                "facts/capabilities/cpu_models must be different from each other",
            ));
        }
        Ok(models)
    }

    pub(crate) fn offered_flags(capabilities: &StrictObject) -> Result<Vec<String>, InputError> {
        let flags = capabilities.strings(
            "cpu_flags",
            MAX_FLAGS,
            cpu_model_regex(),
            MAX_MODEL_LENGTH,
        )?;
        if !flags.iter().all(|f| Self::FLAG_NAMES.contains(&f.as_str())) {
            return Err(InputError::new(
                "facts/capabilities/cpu_flags may only list nested-virt and aes",
            ));
        }
        let unique: HashSet<&str> = flags.iter().map(String::as_str).collect();
        if unique.len() != flags.len() {
            return Err(InputError::new(
                "facts/capabilities/cpu_flags must be different from each other",
            ));
        }
        Ok(flags)
    }

    pub(crate) fn sockets(
        body: &StrictObject,
        kind: &str,
        cpu: i64,
    ) -> Result<Option<i64>, InputError> {
        if !body.has("cpu_sockets") {
            return Ok(None);
        }
        let sockets = body.int("cpu_sockets", Self::ALLOWED_SOCKETS)?;
        if kind != "vm" {
            return Err(InputError::new("cpu_sockets can only be set when kind is vm"));
        }
        if cpu % sockets != 0 {
            return Err(InputError::new("cpu must be a multiple of cpu_sockets"));
        }
        Ok((sockets != 1).then_some(sockets))
    }

    pub(crate) fn cpu_type(body: &StrictObject, kind: &str) -> Result<Option<String>, InputError> {
        if !body.has("cpu_type") {
            return Ok(None);
        }
        let chosen = body.string("cpu_type", Some(cpu_model_regex()), 1, MAX_MODEL_LENGTH)?;
        if kind != "vm" {
            return Err(InputError::new("cpu_type can only be set when kind is vm"));
        }
        Ok((chosen != Self::HOST_MODEL).then_some(chosen))
    }

    pub(crate) fn flags(
        body: &StrictObject,
        kind: &str,
    ) -> Result<Option<HashMap<String, String>>, InputError> {
        if !body.has("cpu_flags") {
            return Ok(None);
        }
        let object = body.object("cpu_flags", &Self::FLAG_NAMES)?;
        let keys = object.keys();
        let mut map = HashMap::with_capacity(keys.len());
        for key in keys {
            let val = object.choice(&key, &Self::FLAG_VALUES)?;
            map.insert(key, val);
        }
        if map.is_empty() {
            return Err(InputError::new("cpu_flags must name at least one flag"));
        }
        if kind != "vm" {
            return Err(InputError::new("cpu_flags can only be set when kind is vm"));
        }
        Ok(Some(map))
    }

    pub(crate) fn limit_percent(
        body: &StrictObject,
        kind: &str,
        cpu: i64,
    ) -> Result<Option<i64>, InputError> {
        if !body.has("cpu_limit_percent") {
            return Ok(None);
        }
        let percent = body.int("cpu_limit_percent", Self::ALLOWED_LIMIT_PERCENT)?;
        if kind != "container" {
            return Err(InputError::new(
                "cpu_limit_percent can only be set when kind is container",
            ));
        }
        if percent > cpu * PERCENT_PER_CORE {
            return Err(InputError::new("cpu_limit_percent can be at most cpu x 100"));
        }
        Ok(Some(percent))
    }

    pub fn flags_text(flags: &HashMap<String, String>) -> String {
        let mut pairs: Vec<(&String, &String)> = flags.iter().collect();
        pairs.sort_by(|a, b| a.0.cmp(b.0));
        pairs
            .into_iter()
            .map(|(k, v)| format!("{k} {v}"))
            .collect::<Vec<_>>()
            .join(", ")
    }

    pub fn refusal(
        capabilities: Option<&Capabilities>,
        wish: &PlacementWish,
    ) -> Option<PlacementRefusal> {
        let msg = missing_cpu_setting(capabilities, wish)?;
        Some(PlacementRefusal::new(MISSING_CODE, msg, "capability", 1, 0))
    }
}

fn missing_cpu_setting(offer: Option<&Capabilities>, wish: &PlacementWish) -> Option<String> {
    if wish.cpu_sockets.is_some_and(|s| s > 1) && !offer.is_some_and(|c| c.cpu_topology) {
        return Some(
            "This machine cannot give a VM more than one socket. Update its helper, or pick 1 socket."
                .to_string(),
        );
    }
    if let Some(msg) = missing_cpu_type(offer, wish.cpu_type.as_deref()) {
        return Some(msg);
    }
    if let Some(flag) = first_missing_flag(offer, wish.cpu_flags.as_ref()) {
        return Some(format!(
            "This machine cannot switch the {flag} flag. Update its helper, or leave the flag on Default."
        ));
    }
    if wish.cpu_limit_percent.is_some() && !offer.is_some_and(|c| c.cpu_limit) {
        return Some(
            "This machine cannot cap a container's CPU time. Update its helper, or leave the CPU limit empty."
                .to_string(),
        );
    }
    None
}

fn missing_cpu_type(offer: Option<&Capabilities>, requested: Option<&str>) -> Option<String> {
    let cpu_type = requested?;
    if offer.is_some_and(|c| c.cpu_models.iter().any(|m| m == cpu_type)) {
        return None;
    }
    Some(format!(
        "This machine cannot set the CPU type {cpu_type}. Update its helper, or pick host."
    ))
}

fn first_missing_flag<'a>(
    offer: Option<&Capabilities>,
    flags: Option<&'a HashMap<String, String>>,
) -> Option<&'a str> {
    let map = flags?;
    let mut keys: Vec<&str> = map.keys().map(String::as_str).collect();
    keys.sort_unstable();
    keys.into_iter()
        .find(|&f| !offer.is_some_and(|c| c.cpu_flags.iter().any(|offered| offered == f)))
}

#[cfg(test)]
#[path = "cpu_settings_tests.rs"]
mod tests;
