//! Operator authentication storage: `AdminStore` (`id = 1`, standard padded Base64 salt & PBKDF2 hash)
//! and `SessionStore` (SHA-256 hex session tokens, 12-hour lifetime) (`Auth/AdminStore.swift` + `SessionStore.swift`).

use crate::db::{Database, DatabaseError, SqlValue};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use pbkdf2::pbkdf2_hmac;
use rand::rngs::OsRng;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

/// Default token byte length (`32` bytes -> 43 base64url chars, matching `Tokens.defaultBytes`).
pub const RANDOM_TOKEN_BYTES: usize = 32;

/// Generates a random 32-byte unpadded base64url token (`Tokens.random()`).
pub(crate) fn random_token() -> String {
    let mut bytes = [0u8; RANDOM_TOKEN_BYTES];
    OsRng.fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Computes the 64-character lowercase hex SHA-256 digest of `text` (`Tokens.sha256Hex`).
pub(crate) fn sha256_hex(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    hex::encode(digest)
}

/// PBKDF2-HMAC-SHA256 password hashing matching `RootCore/Auth/PasswordHash.swift`.
pub struct PasswordHash;

impl PasswordHash {
    /// PBKDF2-HMAC-SHA256 iteration count (`120_000`).
    pub const ITERATIONS: u32 = 120_000;
    /// Salt length in bytes (`16`).
    pub const SALT_BYTES: usize = 16;
    /// Derived key length in bytes (`32`).
    pub const HASH_BYTES: usize = 32;
    /// Minimum password length on local-only panel (`8`).
    pub const MIN_LENGTH: usize = 8;
    /// Minimum password length on public internet panel (`12`).
    pub const MIN_LENGTH_PUBLIC: usize = 12;
    /// Maximum password length (`200`).
    pub const MAX_LENGTH: usize = 200;

    /// Generates a cryptographically random 16-byte salt.
    pub fn random_salt() -> Vec<u8> {
        let mut salt = vec![0u8; Self::SALT_BYTES];
        OsRng.fill_bytes(&mut salt);
        salt
    }

    /// Derives a 32-byte PBKDF2-HMAC-SHA256 hash.
    pub fn derive(password: &str, salt: &[u8], iterations: u32) -> Vec<u8> {
        let mut out = vec![0u8; Self::HASH_BYTES];
        pbkdf2_hmac::<Sha256>(password.as_bytes(), salt, iterations, &mut out);
        out
    }

    /// Constant-time verification of `password` against stored `salt`, `iterations`, and `expected` hash.
    pub fn matches(password: &str, salt: &[u8], iterations: u32, expected: &[u8]) -> bool {
        if iterations == 0 || expected.len() != Self::HASH_BYTES {
            return false;
        }
        let derived = Self::derive(password, salt, iterations);
        bool::from(derived.ct_eq(expected))
    }
}

/// Stored operator account row (`id = 1` in `admin` table).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdminRecord {
    pub username: String,
    pub salt: Vec<u8>,
    pub hash: Vec<u8>,
    pub iterations: u32,
}

/// Single-operator account store (`Auth/AdminStore.swift`).
#[derive(Debug, Clone)]
pub struct AdminStore {
    database: Database,
}

impl AdminStore {
    /// Creates an `AdminStore` backed by `database`.
    pub fn new(database: impl Into<Database>) -> Self {
        Self {
            database: database.into(),
        }
    }

    /// Returns `true` when the single operator account has been configured.
    pub fn is_configured(&self) -> bool {
        self.get().ok().flatten().is_some()
    }

    /// Reads the single operator account (`WHERE id = 1`), decoding standard padded Base64 `salt` and `hash`.
    pub fn get(&self) -> Result<Option<AdminRecord>, DatabaseError> {
        let rows = self.database.query(
            "SELECT username, salt, hash, iterations FROM admin WHERE id = 1",
            &[],
        )?;
        let Some(row) = rows.first() else {
            return Ok(None);
        };
        let Ok(salt) = STANDARD.decode(row.string("salt").as_bytes()) else {
            return Ok(None);
        };
        let Ok(hash) = STANDARD.decode(row.string("hash").as_bytes()) else {
            return Ok(None);
        };
        let Ok(iterations) = u32::try_from(row.int("iterations")) else {
            return Ok(None);
        };
        if iterations == 0 {
            return Ok(None);
        }
        Ok(Some(AdminRecord {
            username: row.string_owned("username"),
            salt,
            hash,
            iterations,
        }))
    }

    /// Creates the operator account (`id = 1`). Returns `Ok(false)` when one already exists so a second
    /// setup call can never replace the existing account.
    pub fn create(&self, username: &str, password: &str) -> Result<bool, DatabaseError> {
        if self.get()?.is_some() {
            return Ok(false);
        }
        let salt = PasswordHash::random_salt();
        let hash = PasswordHash::derive(password, &salt, PasswordHash::ITERATIONS);
        let changed = self.database.execute(
            "INSERT OR IGNORE INTO admin (id, username, salt, hash, iterations) VALUES (1, ?, ?, ?, ?)",
            &[
                SqlValue::text(username),
                SqlValue::Text(STANDARD.encode(&salt)),
                SqlValue::Text(STANDARD.encode(&hash)),
                SqlValue::Int(i64::from(PasswordHash::ITERATIONS)),
            ],
        )?;
        Ok(changed == 1)
    }
}

/// Active operator session looked up by cookie token (`SessionRecord` in `SessionStore.swift`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRecord {
    pub username: String,
    pub csrf_token: String,
}

/// Operator session store (`Auth/SessionStore.swift`). Only the SHA-256 hex of the cookie token is stored.
#[derive(Debug, Clone)]
pub struct SessionStore {
    database: Database,
}

impl SessionStore {
    /// Session lifetime in seconds (`12 * 3600 = 43_200`).
    pub const LIFETIME_SECS: i64 = 12 * 3_600;

    /// Creates a `SessionStore` backed by `database`.
    pub fn new(database: impl Into<Database>) -> Self {
        Self {
            database: database.into(),
        }
    }

    /// Prunes expired sessions (`expires_at <= now`) and creates a fresh `(token, csrf_token)` pair.
    pub fn create(&self, username: &str, now: i64) -> Result<(String, String), DatabaseError> {
        let token = random_token();
        let csrf = random_token();
        let token_hash = sha256_hex(&token);
        let expires_at = now + Self::LIFETIME_SECS;
        self.database.execute(
            "DELETE FROM sessions WHERE expires_at <= ?",
            &[SqlValue::Int(now)],
        )?;
        self.database.execute(
            "INSERT INTO sessions (token_hash, username, csrf_token, created_at, expires_at) VALUES (?, ?, ?, ?, ?)",
            &[
                SqlValue::Text(token_hash),
                SqlValue::text(username),
                SqlValue::Text(csrf.clone()),
                SqlValue::Int(now),
                SqlValue::Int(expires_at),
            ],
        )?;
        Ok((token, csrf))
    }

    /// Looks up a non-expired session (`expires_at > now`) by plaintext cookie `token`.
    pub fn lookup(&self, token: &str, now: i64) -> Result<Option<SessionRecord>, DatabaseError> {
        let token_hash = sha256_hex(token);
        let rows = self.database.query(
            "SELECT username, csrf_token FROM sessions WHERE token_hash = ? AND expires_at > ?",
            &[SqlValue::Text(token_hash), SqlValue::Int(now)],
        )?;
        Ok(rows.first().map(|row| SessionRecord {
            username: row.string_owned("username"),
            csrf_token: row.string_owned("csrf_token"),
        }))
    }

    /// Deletes a session by plaintext cookie `token`.
    pub fn delete(&self, token: &str) -> Result<(), DatabaseError> {
        let token_hash = sha256_hex(token);
        self.database.execute(
            "DELETE FROM sessions WHERE token_hash = ?",
            &[SqlValue::Text(token_hash)],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Migrations;

    const NOW: i64 = 1_800_000_000;

    fn setup() -> Database {
        let db = Database::open_in_memory().expect("open in-memory db");
        Migrations::migrate(&db).expect("migrate db");
        db
    }

    #[test]
    fn admin_account_created_once_with_padded_base64_and_hash_only() {
        let db = setup();
        let admin = AdminStore::new(&db);
        assert!(!admin.is_configured());
        assert!(admin
            .create("admin", "a long enough password")
            .expect("create admin"));
        assert!(admin.is_configured());
        assert!(
            !admin
                .create("intruder", "another password!")
                .expect("second create"),
            "a second account must never replace the first"
        );

        let record = admin.get().expect("get admin").expect("admin exists");
        assert_eq!(record.username, "admin");
        assert_eq!(record.iterations, PasswordHash::ITERATIONS);
        assert!(PasswordHash::matches(
            "a long enough password",
            &record.salt,
            record.iterations,
            &record.hash
        ));
        assert!(!PasswordHash::matches(
            "another password!",
            &record.salt,
            record.iterations,
            &record.hash
        ));

        let rows = db.query("SELECT salt, hash FROM admin", &[]).expect("raw");
        let raw_salt = rows[0].string("salt");
        let raw_hash = rows[0].string("hash");
        assert!(raw_salt.ends_with('='), "16-byte standard base64 has '=' padding");
        assert!(raw_hash.ends_with('='), "32-byte standard base64 has '=' padding");
        assert!(!format!("{raw_salt}{raw_hash}").contains("a long enough password"));
    }

    #[test]
    fn sessions_lookup_expiry_pruning_and_hashed_storage() {
        let db = setup();
        let sessions = SessionStore::new(&db);
        let (token, csrf) = sessions.create("admin", NOW).expect("create session");

        let found = sessions
            .lookup(&token, NOW)
            .expect("lookup")
            .expect("present");
        assert_eq!(found.username, "admin");
        assert_eq!(found.csrf_token, csrf);

        let stored_hash = db
            .query("SELECT token_hash FROM sessions", &[])
            .expect("query")[0]
            .string_owned("token_hash");
        assert_ne!(stored_hash, token);
        assert_eq!(stored_hash, sha256_hex(&token));

        assert!(sessions.lookup("wrong", NOW).expect("wrong").is_none());
        assert!(sessions
            .lookup(&token, NOW + SessionStore::LIFETIME_SECS)
            .expect("at exact expiry")
            .is_none());

        let (token2, _) = sessions
            .create("admin", NOW + SessionStore::LIFETIME_SECS)
            .expect("create prunes expired");
        let count = db
            .query("SELECT COUNT(*) AS n FROM sessions", &[])
            .expect("count")[0]
            .int("n");
        assert_eq!(count, 1);

        sessions.delete(&token2).expect("delete");
        assert!(sessions
            .lookup(&token2, NOW + SessionStore::LIFETIME_SECS)
            .expect("deleted")
            .is_none());
    }
}
