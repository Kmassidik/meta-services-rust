//! Reason a workload stopped on its own (`stopped_reason` in contract 1.3.0).

use crate::strict::{InputError, StrictObject};
use crate::untrusted_text::UntrustedText;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::ops::RangeInclusive;
use std::sync::OnceLock;

const MAX_RECEIVED_CHARACTERS: usize = 20_000;
const EXIT_CODE_RANGE: RangeInclusive<i64> = -1000..=1000;
const GIGABYTES_RANGE: RangeInclusive<f64> = 0.0..=1_000_000.0;
const CODE_MAX_LEN: usize = 64;

fn code_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\A[a-z0-9_]{1,64}\z").expect("stopped code regex"))
}

/// Helper-reported exit code, sanitized log tail, or GPU-watchdog stop metadata.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoppedReasonReport {
    #[serde(default, alias = "exitCode")]
    pub exit_code: Option<i64>,
    #[serde(alias = "logTail")]
    pub log_tail: String,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default, alias = "usedGb")]
    pub used_gb: Option<f64>,
    #[serde(default, alias = "limitGb")]
    pub limit_gb: Option<f64>,
}

impl StoppedReasonReport {
    pub const MAX_LINES: usize = 12;
    pub const MAX_BYTES: usize = 2048;
    pub const MAX_MESSAGE_BYTES: usize = 300;
    pub(crate) const KEYS: [&'static str; 6] = [
        "exit_code",
        "log_tail",
        "code",
        "message",
        "used_gb",
        "limit_gb",
    ];

    pub fn new(exit_code: Option<i64>, log_tail: impl Into<String>) -> Self {
        Self {
            exit_code,
            log_tail: log_tail.into(),
            code: None,
            message: None,
            used_gb: None,
            limit_gb: None,
        }
    }

    pub fn with_watchdog(
        exit_code: Option<i64>,
        log_tail: impl Into<String>,
        code: Option<String>,
        message: Option<String>,
        used_gb: Option<f64>,
        limit_gb: Option<f64>,
    ) -> Self {
        Self {
            exit_code,
            log_tail: log_tail.into(),
            code,
            message,
            used_gb,
            limit_gb,
        }
    }

    pub(crate) fn parse(object: &StrictObject) -> Result<Self, InputError> {
        let exit_code = if object.has("exit_code") {
            Some(object.int("exit_code", EXIT_CODE_RANGE)?)
        } else {
            None
        };
        let raw_tail = if object.has("log_tail") {
            object.simple_string("log_tail", MAX_RECEIVED_CHARACTERS)?
        } else {
            String::new()
        };
        let log_tail = UntrustedText::tail(&raw_tail, Self::MAX_LINES, Self::MAX_BYTES);
        let code = if object.has("code") {
            Some(object.string("code", Some(code_regex()), 1, CODE_MAX_LEN)?)
        } else {
            None
        };
        let message = object
            .optional_string("message", MAX_RECEIVED_CHARACTERS)?
            .map(|m| UntrustedText::tail(&m, Self::MAX_LINES, Self::MAX_MESSAGE_BYTES));
        let used_gb = if object.has("used_gb") {
            Some(object.double("used_gb", GIGABYTES_RANGE)?)
        } else {
            None
        };
        let limit_gb = if object.has("limit_gb") {
            Some(object.double("limit_gb", GIGABYTES_RANGE)?)
        } else {
            None
        };
        Ok(Self {
            exit_code,
            log_tail,
            code,
            message,
            used_gb,
            limit_gb,
        })
    }
}
