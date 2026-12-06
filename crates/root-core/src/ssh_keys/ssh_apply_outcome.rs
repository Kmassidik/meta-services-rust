//! Parses a helper's HTTP reply to applying SSH keys inside a VM (`SshApplyOutcome.swift`).

use crate::ssh_keys::SshdProgress;
use serde_json::Value;

const OK_STATUS: u16 = 200;
const BAD_GATEWAY_STATUS: u16 = 502;
const INVALID_STATUS: u16 = 400;

/// Interpreted outcome of calling a helper's SSH key apply endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SshApplyOutcome {
    Applied { sshd: Option<String> },
    SshdFailed { message: String },
    HelperTooOld,
    NotApplied,
}

impl SshApplyOutcome {
    pub const KNOWN_SSHD_STATES: [&'static str; 3] = ["running", "installed", "missing"];
    pub const INSTALL_FAILED_CODE: &'static str = "sshd_install_failed";

    pub fn read(status: Option<u16>, json: Option<&Value>, expected_keys: usize) -> Self {
        match status {
            Some(OK_STATUS) => parse_ok_apply(json, expected_keys),
            Some(BAD_GATEWAY_STATUS) => parse_sshd_failure(json).unwrap_or(Self::NotApplied),
            Some(INVALID_STATUS) => Self::HelperTooOld,
            _ => Self::NotApplied,
        }
    }
}

fn parse_ok_apply(json: Option<&Value>, expected_keys: usize) -> SshApplyOutcome {
    let Some(obj) = json.and_then(|v| v.as_object()) else {
        return SshApplyOutcome::NotApplied;
    };
    let Some(applied) = obj.get("applied").and_then(|v| v.as_u64()) else {
        return SshApplyOutcome::NotApplied;
    };
    if applied != expected_keys as u64 {
        return SshApplyOutcome::NotApplied;
    }
    let sshd = obj
        .get("sshd")
        .and_then(|v| v.as_str())
        .filter(|s| SshApplyOutcome::KNOWN_SSHD_STATES.contains(s))
        .map(String::from);
    SshApplyOutcome::Applied { sshd }
}

fn parse_sshd_failure(json: Option<&Value>) -> Option<SshApplyOutcome> {
    let err_obj = json?.as_object()?.get("error")?.as_object()?;
    if err_obj.get("code")?.as_str()? != SshApplyOutcome::INSTALL_FAILED_CODE {
        return None;
    }
    let msg = SshdProgress::failure_message(err_obj.get("message").and_then(|v| v.as_str()));
    Some(SshApplyOutcome::SshdFailed { message: msg })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_applied_sshd_failed_old_helper_and_not_applied() {
        assert_eq!(
            SshApplyOutcome::read(
                Some(200),
                Some(&json!({"applied": 2, "sshd": "running", "installed": true})),
                2
            ),
            SshApplyOutcome::Applied {
                sshd: Some("running".into())
            }
        );
        assert_eq!(
            SshApplyOutcome::read(Some(200), Some(&json!({"applied": 2, "sshd": "<b>x</b>"})), 2),
            SshApplyOutcome::Applied { sshd: None }
        );
        assert_eq!(
            SshApplyOutcome::read(Some(200), Some(&json!({"applied": 1, "sshd": "running"})), 2),
            SshApplyOutcome::NotApplied
        );
        assert_eq!(
            SshApplyOutcome::read(
                Some(502),
                Some(&json!({"error": {"code": "sshd_install_failed", "message": "No network."}})),
                2
            ),
            SshApplyOutcome::SshdFailed {
                message: "No network.".into()
            }
        );
        assert_eq!(
            SshApplyOutcome::read(
                Some(502),
                Some(&json!({"error": {"code": "sshd_install_failed"}})),
                2
            ),
            SshApplyOutcome::SshdFailed {
                message: SshdProgress::UNCLEAR_FAILURE_MESSAGE.into()
            }
        );
        assert_eq!(
            SshApplyOutcome::read(Some(400), Some(&json!({"error": {"code": "invalid_input"}})), 2),
            SshApplyOutcome::HelperTooOld
        );
        assert_eq!(SshApplyOutcome::read(Some(409), None, 2), SshApplyOutcome::NotApplied);
        assert_eq!(SshApplyOutcome::read(None, None, 2), SshApplyOutcome::NotApplied);
    }
}
