//! Parses a helper's HTTP reply to `POST /v1/workloads/{id}/apps` (`AppInstallOutcome.swift`).

use crate::apps::AppRecord;
use serde_json::Value;

const OK_STATUS: u16 = 200;
const BAD_GATEWAY_STATUS: u16 = 502;
const MISSING_ROUTE_STATUS: u16 = 404;
const INVALID_STATUS: u16 = 400;
const SHA256_LENGTH: usize = 64;
const FIRST_PRINTABLE: u32 = 0x20;
const DELETE_CHAR: u32 = 0x7F;

/// Interpreted outcome of calling a helper's app installer endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppInstallOutcome {
    Installed {
        version: Option<String>,
        installer_sha256: Option<String>,
        changed: bool,
    },
    Failed {
        message: String,
        log_tail: Vec<String>,
    },
    HelperTooOld,
    NotDone,
}

impl AppInstallOutcome {
    pub const MAX_LOG_LINES: usize = 12;
    pub const MAX_LOG_LINE_CHARACTERS: usize = 200;
    pub const MAX_MESSAGE_CHARACTERS: usize = 300;
    pub const MAX_VERSION_CHARACTERS: usize = 64;
    pub const INSTALL_FAILED_CODE: &'static str = "app_install_failed";

    pub fn read(status: Option<u16>, json: Option<&Value>, expected_app: &str) -> Self {
        match status {
            Some(OK_STATUS) => parse_installed(json, expected_app).unwrap_or(Self::NotDone),
            Some(BAD_GATEWAY_STATUS) => parse_failure(json).unwrap_or(Self::NotDone),
            Some(MISSING_ROUTE_STATUS | INVALID_STATUS) => Self::HelperTooOld,
            _ => Self::NotDone,
        }
    }

    pub fn message_from_helper(helper_text: Option<&str>) -> String {
        let line = plain_line(helper_text.unwrap_or(""));
        if line.is_empty() {
            return AppRecord::UNCLEAR_FAILURE_MESSAGE.to_string();
        }
        line.chars().take(Self::MAX_MESSAGE_CHARACTERS).collect()
    }

    pub fn clean_log<S: AsRef<str>>(lines: &[S]) -> Vec<String> {
        let kept: Vec<String> = lines
            .iter()
            .map(|line| {
                plain_line(line.as_ref())
                    .chars()
                    .take(Self::MAX_LOG_LINE_CHARACTERS)
                    .collect::<String>()
            })
            .filter(|s| !s.is_empty())
            .collect();
        let start = kept.len().saturating_sub(Self::MAX_LOG_LINES);
        kept[start..].to_vec()
    }
}

fn parse_installed(json: Option<&Value>, expected_app: &str) -> Option<AppInstallOutcome> {
    let obj = json?.as_object()?;
    if obj.get("app")?.as_str()? != expected_app {
        return None;
    }
    let changed = obj.get("installed")?.as_bool()?;
    let version = obj
        .get("version")
        .and_then(|v| v.as_str())
        .map(|s| plain_line(s).chars().take(AppInstallOutcome::MAX_VERSION_CHARACTERS).collect::<String>())
        .filter(|s| !s.is_empty());
    let installer_sha256 = obj
        .get("installer_sha256")
        .and_then(|v| v.as_str())
        .filter(|s| is_lowercase_sha256(s))
        .map(String::from);
    Some(AppInstallOutcome::Installed {
        version,
        installer_sha256,
        changed,
    })
}

fn parse_failure(json: Option<&Value>) -> Option<AppInstallOutcome> {
    let err_obj = json?.as_object()?.get("error")?.as_object()?;
    if err_obj.get("code")?.as_str()? != AppInstallOutcome::INSTALL_FAILED_CODE {
        return None;
    }
    let raw_lines: Vec<&str> = err_obj
        .get("log_tail")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|item| item.as_str()).collect())
        .unwrap_or_default();
    let msg = AppInstallOutcome::message_from_helper(err_obj.get("message").and_then(|v| v.as_str()));
    Some(AppInstallOutcome::Failed {
        message: msg,
        log_tail: AppInstallOutcome::clean_log(&raw_lines),
    })
}

fn plain_line(text: &str) -> String {
    let printable: String = text
        .chars()
        .filter(|&c| {
            let v = c as u32;
            v >= FIRST_PRINTABLE && v != DELETE_CHAR
        })
        .collect();
    printable.trim().to_string()
}

fn is_lowercase_sha256(text: &str) -> bool {
    text.len() == SHA256_LENGTH
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::AppCatalog;
    use serde_json::json;

    #[test]
    fn parses_installed_failed_old_helper_and_not_done_outcomes() {
        let sha = "ab".repeat(32);
        assert_eq!(
            AppInstallOutcome::read(
                Some(200),
                Some(&json!({"app": "openclaw", "installed": true, "version": "1.2.3", "installer_sha256": sha})),
                "openclaw"
            ),
            AppInstallOutcome::Installed {
                version: Some("1.2.3".into()),
                installer_sha256: Some(sha.clone()),
                changed: true
            }
        );
        assert_eq!(
            AppInstallOutcome::read(
                Some(200),
                Some(&json!({"app": "openclaw", "installed": false, "version": null, "installer_sha256": "NOT-HEX"})),
                "openclaw"
            ),
            AppInstallOutcome::Installed {
                version: None,
                installer_sha256: None,
                changed: false
            }
        );
        for bad in [
            None,
            Some(json!({})),
            Some(json!({"app": "hermes", "installed": true})),
            Some(json!({"app": "openclaw", "installed": "yes"})),
        ] {
            assert_eq!(
                AppInstallOutcome::read(Some(200), bad.as_ref(), "openclaw"),
                AppInstallOutcome::NotDone
            );
        }

        let lines: Vec<String> = (1..=30).map(|i| format!("line {i}")).collect();
        let fail_body = json!({
            "error": {"code": "app_install_failed", "message": "Download failed", "log_tail": lines}
        });
        assert_eq!(
            AppInstallOutcome::read(Some(502), Some(&fail_body), "openclaw"),
            AppInstallOutcome::Failed {
                message: "Download failed".into(),
                log_tail: lines[18..].to_vec(),
            }
        );

        let hostile_fail = json!({
            "error": {"code": "app_install_failed", "message": "\n", "log_tail": ["\x1b[31mred\x07", "x".repeat(500), "", 5]}
        });
        assert_eq!(
            AppInstallOutcome::read(Some(502), Some(&hostile_fail), "openclaw"),
            AppInstallOutcome::Failed {
                message: "Setting up the app failed. Try again.".into(),
                log_tail: vec!["[31mred".into(), "x".repeat(200)],
            }
        );

        assert_eq!(
            AppInstallOutcome::read(Some(404), None, "openclaw"),
            AppInstallOutcome::HelperTooOld
        );
        assert_eq!(
            AppInstallOutcome::read(Some(400), None, "openclaw"),
            AppInstallOutcome::HelperTooOld
        );
        assert_eq!(
            AppInstallOutcome::read(Some(409), None, "openclaw"),
            AppInstallOutcome::NotDone
        );
        assert_eq!(AppInstallOutcome::read(None, None, "openclaw"), AppInstallOutcome::NotDone);
        assert_eq!(AppCatalog::CALL_SECONDS, 1500);
    }
}
