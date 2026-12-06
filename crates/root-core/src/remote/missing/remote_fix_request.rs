//! "Install it for me": the login of Connect (an address, or a machine that is already added),
//! which part to install, and the sudo password typed in the panel (empty only for a login that needs none).

use super::missing_part::MissingPart;
use super::sudo_password::SudoPassword;
use crate::remote::remote_login_target::RemoteLoginTarget;
use crate::remote::remote_requests::{Login, RemoteLoginRequest};
use crate::strict::{InputError, StrictObject};

const FIX_FIELD: &str = "fix";
const SUDO_PASSWORD_FIELD: &str = "sudo_password";
const FIX_MIN_LENGTH: usize = 1;
const FIX_MAX_LENGTH: usize = 20;
const BAD_FIX_MESSAGE: &str = "fix must be vm_tool, python, gpu_toolkit, vm_packages, autostart or firewall";

#[derive(Debug)]
pub struct RemoteFixRequest {
    pub target: RemoteLoginTarget,
    pub login: Login,
    pub part: MissingPart,
    pub sudo_password: SudoPassword,
}

impl RemoteFixRequest {
    pub const LONGEST_PASSWORD: usize = RemoteLoginRequest::LONGEST_PASSWORD;

    pub fn new(body: &[u8]) -> Result<Self, InputError> {
        let mut allowed: Vec<&str> = RemoteLoginRequest::FIELDS.to_vec();
        allowed.extend([RemoteLoginTarget::MACHINE_FIELD, FIX_FIELD, SUDO_PASSWORD_FIELD]);
        let object = StrictObject::from_slice(body, &allowed)?;
        let target = RemoteLoginTarget::parse(&object)?;
        let login = RemoteLoginRequest::login(&object)?;
        let raw_fix = object.string(FIX_FIELD, None, FIX_MIN_LENGTH, FIX_MAX_LENGTH)?;
        let Some(part) = MissingPart::from_raw(&raw_fix) else {
            return Err(InputError::new(BAD_FIX_MESSAGE));
        };
        let password = object.optional_string(SUDO_PASSWORD_FIELD, Self::LONGEST_PASSWORD)?.unwrap_or_default();
        Ok(Self { target, login, part, sudo_password: SudoPassword::new(&password) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Map, Value};

    fn base_map() -> Map<String, Value> {
        let fp = format!("SHA256:{}", "A".repeat(43));
        let Value::Object(map) = json!({
            "host": "192.168.100.40",
            "user": "build",
            "fingerprint": fp,
            "use_key": true,
            "fix": "vm_tool",
            "sudo_password": "Fake-Pass-9f3a",
        }) else {
            unreachable!()
        };
        map
    }

    fn request(changes: &[(&str, Value)]) -> Result<RemoteFixRequest, InputError> {
        let mut map = base_map();
        for (key, value) in changes {
            map.insert((*key).to_string(), value.clone());
        }
        let body = serde_json::to_vec(&Value::Object(map)).expect("json");
        RemoteFixRequest::new(&body)
    }

    #[test]
    fn has_login_part_and_password() {
        let value = request(&[]).expect("valid request");
        assert_eq!(value.login, Login::ParentKey);
        let RemoteLoginTarget::Typed { target, .. } = &value.target else {
            panic!("expected a typed address");
        };
        assert_eq!(target.user, "build");
        assert_eq!(value.part, MissingPart::VmTool);
        assert_eq!(value.sudo_password.standard_input(), b"Fake-Pass-9f3a\n");
        let debug_text = format!("{value:?}");
        assert!(!debug_text.contains("Fake-Pass-9f3a"), "printing the request must not show the password");
    }

    #[test]
    fn sudo_password_may_be_left_out_for_login_that_needs_none() {
        let mut map = base_map();
        map.remove("sudo_password");
        let body = serde_json::to_vec(&Value::Object(map)).expect("json");
        let value = RemoteFixRequest::new(&body).expect("valid without sudo_password");
        assert!(value.sudo_password.is_empty());
    }

    #[test]
    fn only_known_parts_and_fields_pass() {
        assert!(request(&[("fix", json!("rm -rf"))]).is_err());
        assert!(request(&[("fix", json!(""))]).is_err());
        assert!(request(&[("extra", json!(1))]).is_err());
        assert!(request(&[("sudo_password", json!("x".repeat(257)))]).is_err());
        assert!(request(&[("fix", json!("python"))]).is_ok());
    }

    #[test]
    fn login_rules_of_connect_still_apply() {
        assert!(request(&[("use_key", json!(false))]).is_err(), "neither a password nor the key");
        assert!(request(&[("password", json!("x"))]).is_err(), "both a password and the key");
        assert!(request(&[("user", json!("a;b"))]).is_err());
        assert!(request(&[("use_key", json!(false)), ("password", json!("login-pass"))]).is_ok());
    }
}
