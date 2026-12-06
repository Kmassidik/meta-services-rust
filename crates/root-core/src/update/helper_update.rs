//! Helper SHA-256 fingerprint (`AgentBuild`) and update eligibility (`HelperUpdate`, `HelperUpdateRules`).

use crate::strict::{InputError, StrictObject};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::OnceLock;

fn agent_build_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\A[0-9a-f]{64}\z").expect("agent build regex"))
}

/// 64-character lowercase hex SHA-256 fingerprint of a helper binary.
pub struct AgentBuild;

impl AgentBuild {
    pub const LENGTH: usize = 64;
    pub const SHORT_LENGTH: usize = 8;

    pub fn is_valid(text: &str) -> bool {
        agent_build_regex().is_match(text)
    }

    pub fn short(build: &str) -> String {
        build.chars().take(Self::SHORT_LENGTH).collect()
    }

    pub(crate) fn optional(object: &StrictObject, key: &str) -> Result<Option<String>, InputError> {
        if !object.has(key) {
            return Ok(None);
        }
        object
            .string(key, Some(agent_build_regex()), Self::LENGTH, Self::LENGTH)
            .map(Some)
    }
}

/// Update availability summary for one machine (`null`s always serialized).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelperUpdate {
    pub available: bool,
    #[serde(alias = "currentBuild")]
    pub current_build: Option<String>,
    #[serde(alias = "newestBuild")]
    pub newest_build: Option<String>,
    pub reason: Option<String>,
}

impl HelperUpdate {
    pub fn new(
        available: bool,
        current_build: Option<String>,
        newest_build: Option<String>,
        reason: Option<String>,
    ) -> Self {
        Self {
            available,
            current_build,
            newest_build,
            reason,
        }
    }
}

/// Pure rules mapping `(os, arch)` to a staged helper binary and deciding whether an update is available.
pub struct HelperUpdateRules;

impl HelperUpdateRules {
    pub const NO_BUILD_REASON: &'static str = "The parent has no MetaService program for this kind of computer, so its helper cannot be updated from here.";
    pub const NOT_REPORTED_REASON: &'static str = "This machine has not reported in yet, so the parent does not know what kind of computer it is.";

    pub fn system(os: Option<&str>, arch: Option<&str>) -> Option<String> {
        let os = os?;
        let arch = arch?;
        let family = if os == "macos" { "darwin" } else { os };
        let chip = if arch == "aarch64" { "arm64" } else { arch };
        Some(format!("{family}-{chip}"))
    }

    pub fn decide(
        os: Option<&str>,
        arch: Option<&str>,
        reported: Option<&str>,
        builds: &HashMap<String, String>,
    ) -> HelperUpdate {
        let current = reported.map(String::from);
        let Some(sys) = Self::system(os, arch) else {
            return HelperUpdate::new(
                false,
                current,
                None,
                Some(Self::NOT_REPORTED_REASON.to_string()),
            );
        };
        let Some(newest) = builds.get(&sys) else {
            return HelperUpdate::new(
                false,
                current,
                None,
                Some(Self::NO_BUILD_REASON.to_string()),
            );
        };
        HelperUpdate::new(
            reported != Some(newest.as_str()),
            current,
            Some(newest.clone()),
            None,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_mapping_update_decisions_json_nulls_and_build_validation() {
        assert_eq!(
            HelperUpdateRules::system(Some("macos"), Some("arm64")).as_deref(),
            Some("darwin-arm64")
        );
        assert_eq!(
            HelperUpdateRules::system(Some("linux"), Some("x86_64")).as_deref(),
            Some("linux-x86_64")
        );
        assert_eq!(
            HelperUpdateRules::system(Some("linux"), Some("aarch64")).as_deref(),
            Some("linux-arm64")
        );
        assert_eq!(HelperUpdateRules::system(None, None), None);

        let old = "a".repeat(64);
        let newest = "b".repeat(64);
        let builds = HashMap::from([
            ("darwin-arm64".into(), newest.clone()),
            ("linux-x86_64".into(), old.clone()),
        ]);

        assert_eq!(
            HelperUpdateRules::decide(Some("macos"), Some("arm64"), Some(&old), &builds),
            HelperUpdate::new(true, Some(old.clone()), Some(newest.clone()), None)
        );
        assert!(!HelperUpdateRules::decide(Some("macos"), Some("arm64"), Some(&newest), &builds).available);
        assert!(HelperUpdateRules::decide(Some("macos"), Some("arm64"), None, &builds).available);
        assert_eq!(
            HelperUpdateRules::decide(Some("linux"), Some("aarch64"), Some(&old), &builds).reason.as_deref(),
            Some(HelperUpdateRules::NO_BUILD_REASON)
        );
        assert_eq!(
            HelperUpdateRules::decide(None, None, None, &builds).reason.as_deref(),
            Some(HelperUpdateRules::NOT_REPORTED_REASON)
        );

        let val = serde_json::to_value(HelperUpdate::new(true, None, Some(newest), None)).unwrap();
        assert!(val["current_build"].is_null() && val["reason"].is_null());

        assert!(AgentBuild::is_valid(&old));
        assert!(!AgentBuild::is_valid(&"A".repeat(64)));
        assert!(!AgentBuild::is_valid("abc"));
        assert_eq!(AgentBuild::short(&old), "aaaaaaaa");
    }
}
