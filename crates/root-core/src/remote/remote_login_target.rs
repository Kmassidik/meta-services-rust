//! Which computer a login is for: one whose address and confirmed host key the request carries,
//! or one that is already added, whose own record has both. A re-check uses the second, so it can
//! only ever look at the machine that is already there.

use super::remote_requests::{Login, RemoteLoginRequest};
use super::remote_target::RemoteTarget;
use crate::strict::{InputError, StrictObject};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteLoginTarget {
    Typed { target: RemoteTarget, fingerprint: String },
    Stored { machine: String },
}

const ADDRESS_FIELDS: [&str; 4] = ["host", "port", "user", "fingerprint"];

impl RemoteLoginTarget {
    /// The field that names a machine that is already added.
    pub const MACHINE_FIELD: &'static str = "machine";

    /// The address and host key, or the name of the machine. Never both.
    pub fn parse(object: &StrictObject) -> Result<Self, InputError> {
        if !object.has(Self::MACHINE_FIELD) {
            let (target, fingerprint) = RemoteLoginRequest::typed(object)?;
            return Ok(Self::Typed { target, fingerprint });
        }
        let keys = object.keys();
        if keys.iter().any(|k| ADDRESS_FIELDS.contains(&k.as_str())) {
            return Err(InputError::new("give the machine, or an address and a host key, not both"));
        }
        Ok(Self::Stored { machine: object.id(Self::MACHINE_FIELD)? })
    }

    /// The machine that is already added, or None when the request carries an address.
    pub fn stored_machine(&self) -> Option<&str> {
        match self {
            Self::Stored { machine } => Some(machine),
            Self::Typed { .. } => None,
        }
    }

    /// The address, host key and login of a request. None when it names a machine that has no
    /// record: a check must never guess an address.
    pub fn resolved(&self, login: Login, stored: Option<&StoredMachine>) -> Option<ResolvedLogin> {
        match self {
            Self::Typed { target, fingerprint } => Some(ResolvedLogin { target: target.clone(), fingerprint: fingerprint.clone(), login }),
            Self::Stored { .. } => {
                let stored = stored?;
                let target = RemoteTarget::new(&stored.host, Some(stored.port), &stored.user).ok()?;
                Some(ResolvedLogin { target, fingerprint: stored.fingerprint.clone(), login })
            }
        }
    }
}

/// What a re-check takes from the record of a machine added over SSH.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredMachine {
    pub host: String,
    pub port: i64,
    pub user: String,
    pub fingerprint: String,
}

impl StoredMachine {
    pub fn new(host: &str, port: i64, user: &str, fingerprint: &str) -> Self {
        Self { host: host.into(), port, user: user.into(), fingerprint: fingerprint.into() }
    }
}

/// Where a login goes, once the address is known: exactly what the SSH code needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedLogin {
    pub target: RemoteTarget,
    pub fingerprint: String,
    pub login: Login,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::remote_requests::VerifyRequest;
    use serde_json::json;

    const FP: &str = "SHA256:viJuXwpW2hjHvK0w4RKrDuXNL+7r2KuOlPC3VkPukWY";

    fn record() -> StoredMachine {
        StoredMachine::new("192.168.100.40", 22, "kurnia", "SHA256:record")
    }

    fn body(value: serde_json::Value) -> Vec<u8> {
        serde_json::to_vec(&value).unwrap()
    }

    #[test]
    fn a_typed_address_resolves_without_a_record() {
        let target = RemoteTarget::new("10.0.0.5", Some(2222), "build").unwrap();
        let typed = RemoteLoginTarget::Typed { target: target.clone(), fingerprint: FP.into() };
        let resolved = typed.resolved(Login::Password("x".into()), None).unwrap();
        assert_eq!(resolved.target, target);
        assert_eq!(resolved.fingerprint, FP);
    }

    #[test]
    fn a_stored_machine_resolves_to_its_own_address_and_host_key() {
        let stored = RemoteLoginTarget::Stored { machine: "office-mini".into() };
        let r = stored.resolved(Login::ParentKey, Some(&record())).unwrap();
        assert_eq!((r.target.host.as_str(), r.target.port, r.target.user.as_str()), ("192.168.100.40", 22, "kurnia"));
        assert_eq!(r.fingerprint, "SHA256:record");
        assert_eq!(r.login, Login::ParentKey);
    }

    #[test]
    fn a_machine_with_no_record_cannot_be_checked() {
        let unknown = RemoteLoginTarget::Stored { machine: "unknown".into() };
        assert!(unknown.resolved(Login::Password("x".into()), None).is_none());
        let office = RemoteLoginTarget::Stored { machine: "office-mini".into() };
        let bad = StoredMachine::new("-oProxyCommand=x", 22, "kurnia", FP);
        assert!(office.resolved(Login::Password("x".into()), Some(&bad)).is_none());
    }

    #[test]
    fn the_machine_field_is_a_machine_name() {
        let v = VerifyRequest::new(&body(json!({"machine": "office-mini", "password": "x"}))).unwrap();
        assert_eq!(v.target.stored_machine(), Some("office-mini"));
        let typed = VerifyRequest::new(&body(json!({"host": "10.0.0.5", "user": "u", "password": "x", "fingerprint": FP}))).unwrap();
        assert_eq!(typed.target.stored_machine(), None);
    }
}
