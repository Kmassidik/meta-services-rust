//! One-time 15-minute machine enrollment tokens (`Machines/EnrollmentStore.swift`).

use crate::auth::{random_token, sha256_hex};
use crate::db::{Database, DatabaseError, SqlValue};
use thiserror::Error;
use unicode_normalization::UnicodeNormalization;

/// Canonical NFC-normalized lowercase form for case- and accent-insensitive machine display-name comparison
/// (`MachineDisplayName.comparable` in Swift).
pub fn comparable_machine_name(name: &str) -> String {
    name.nfc().collect::<String>().to_lowercase()
}

/// Errors returned when issuing an enrollment token.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum EnrollmentError {
    #[error("a machine with that id or display name already exists")]
    MachineExists,
    #[error(transparent)]
    Database(#[from] DatabaseError),
}

/// One-time enrollment token store. Only the SHA-256 hex digest is stored in `enrollments`.
#[derive(Debug, Clone)]
pub struct EnrollmentStore {
    database: Database,
}

impl EnrollmentStore {
    /// Enrollment token lifetime in seconds (`15 * 60 = 900`).
    pub const LIFETIME_SECS: i64 = 15 * 60;

    /// Creates an `EnrollmentStore` backed by `database`.
    pub fn new(database: impl Into<Database>) -> Self {
        Self {
            database: database.into(),
        }
    }

    /// Creates a 15-minute enrollment token for `machine_name`, optionally pinned to `expected_ip`.
    /// Rejects with [`EnrollmentError::MachineExists`] if an existing machine has the same `id` or
    /// NFC case-insensitive `name`.
    pub fn create(
        &self,
        machine_name: &str,
        expected_ip: Option<&str>,
        now: i64,
    ) -> Result<(String, i64), EnrollmentError> {
        let existing = self.database.query("SELECT id, name FROM machines", &[])?;
        let wanted = comparable_machine_name(machine_name);
        let taken = existing.iter().any(|row| {
            row.string("id") == machine_name
                || comparable_machine_name(row.string("name")) == wanted
        });
        if taken {
            return Err(EnrollmentError::MachineExists);
        }
        let token = random_token();
        let expires = now + Self::LIFETIME_SECS;
        self.database.execute(
            "INSERT INTO enrollments (token_hash, machine_name, created_at, expires_at, expected_ip) VALUES (?, ?, ?, ?, ?)",
            &[
                SqlValue::Text(sha256_hex(&token)),
                SqlValue::text(machine_name),
                SqlValue::Int(now),
                SqlValue::Int(expires),
                SqlValue::opt_text(expected_ip),
            ],
        )?;
        Ok((token, expires))
    }

    /// Consumes a one-time token. Returns `Ok(true)` only on the first call, for the matching `machine_name`,
    /// before `expires_at`, and from `expected_ip` when pinned.
    pub fn consume(
        &self,
        token: &str,
        machine_name: &str,
        from_ip: Option<&str>,
        now: i64,
    ) -> Result<bool, DatabaseError> {
        let changed = self.database.execute(
            "UPDATE enrollments SET used_at = ? \
             WHERE token_hash = ? AND machine_name = ? AND used_at IS NULL AND expires_at > ? \
             AND (expected_ip IS NULL OR expected_ip = ?)",
            &[
                SqlValue::Int(now),
                SqlValue::Text(sha256_hex(token)),
                SqlValue::text(machine_name),
                SqlValue::Int(now),
                SqlValue::opt_text(from_ip),
            ],
        )?;
        Ok(changed == 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Migrations;
    use crate::machines::MachineStore;

    const NOW: i64 = 1_800_000_000;

    fn setup() -> (Database, EnrollmentStore) {
        let db = Database::open_in_memory().expect("open db");
        Migrations::migrate(&db).expect("migrate");
        let store = EnrollmentStore::new(&db);
        (db, store)
    }

    #[test]
    fn token_works_once_for_right_name_and_stores_hash_only() {
        let (db, store) = setup();
        let (token, expires) = store.create("dgx", None, NOW).expect("create");
        assert_eq!(expires, NOW + EnrollmentStore::LIFETIME_SECS);

        let stored = db
            .query("SELECT token_hash FROM enrollments", &[])
            .expect("query")[0]
            .string_owned("token_hash");
        assert_ne!(stored, token);
        assert_eq!(stored, sha256_hex(&token));

        assert!(!store.consume(&token, "other", None, NOW).expect("wrong name"));
        assert!(!store
            .consume("nope-nope-nope-nope", "dgx", None, NOW)
            .expect("wrong token"));
        assert!(store.consume(&token, "dgx", None, NOW).expect("first use"));
        assert!(!store.consume(&token, "dgx", None, NOW).expect("second use"));
    }

    #[test]
    fn token_expires_and_respects_expected_ip() {
        let (_db, store) = setup();
        let (token, _) = store.create("dgx", None, NOW).expect("create");
        assert!(!store
            .consume(&token, "dgx", None, NOW + EnrollmentStore::LIFETIME_SECS)
            .expect("expired at boundary"));

        let (pinned, _) = store
            .create("rtx", Some("10.0.0.9"), NOW)
            .expect("create pinned");
        assert!(!store
            .consume(&pinned, "rtx", Some("10.0.0.8"), NOW)
            .expect("wrong ip"));
        assert!(!store
            .consume(&pinned, "rtx", None, NOW)
            .expect("missing ip"));
        assert!(store
            .consume(&pinned, "rtx", Some("10.0.0.9"), NOW)
            .expect("matching ip"));
    }

    #[test]
    fn refuses_existing_machine_id_or_nfc_case_insensitive_display_name() {
        let (db, store) = setup();
        let machines = MachineStore::new(&db);
        machines
            .enroll("mini", "h1", "sealed", None, NOW)
            .expect("enroll");
        machines.rename("mini", "Café Studio").expect("rename");

        assert_eq!(
            store.create("mini", None, NOW).unwrap_err(),
            EnrollmentError::MachineExists
        );
        // Decomposed NFD 'e' + '\u{0301}' in uppercase must collide with NFC "Café Studio".
        assert_eq!(
            store.create("CAFE\u{0301} studio", None, NOW).unwrap_err(),
            EnrollmentError::MachineExists
        );
    }
}
