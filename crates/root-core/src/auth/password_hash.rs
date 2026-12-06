//! Salted PBKDF2-HMAC-SHA256 operator password hashing.

use pbkdf2::pbkdf2_hmac;
use rand::rngs::OsRng;
use rand::RngCore;
use sha2::Sha256;
use subtle::ConstantTimeEq;

pub const KEY_BYTES: usize = 32;

/// Operator password rules and PBKDF2-HMAC-SHA256 derivation.
pub struct PasswordHash;

impl PasswordHash {
    pub const ITERATIONS: u32 = 120_000;
    pub const SALT_BYTES: usize = 16;
    pub const MIN_LENGTH: usize = 8;
    pub const MIN_LENGTH_PUBLIC: usize = 12;
    pub const MAX_LENGTH: usize = 200;

    pub fn minimum_length(public_site: bool) -> usize {
        if public_site {
            Self::MIN_LENGTH_PUBLIC
        } else {
            Self::MIN_LENGTH
        }
    }

    pub fn derive(password: &str, salt: &[u8], iterations: u32) -> [u8; KEY_BYTES] {
        let mut out = [0u8; KEY_BYTES];
        pbkdf2_hmac::<Sha256>(password.as_bytes(), salt, iterations, &mut out);
        out
    }

    pub fn random_salt() -> [u8; Self::SALT_BYTES] {
        let mut salt = [0u8; Self::SALT_BYTES];
        OsRng.fill_bytes(&mut salt);
        salt
    }

    /// Constant-time verification against an expected derived key.
    pub fn matches(password: &str, salt: &[u8], iterations: u32, expected: &[u8]) -> bool {
        let got = Self::derive(password, salt, iterations);
        if got.len() != expected.len() {
            return false;
        }
        bool::from(got.as_slice().ct_eq(expected))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_rfc7914_vector() {
        let key = PasswordHash::derive("passwd", b"salt", 1);
        assert_eq!(
            hex::encode(key),
            "55ac046e56e3089fec1691c22544b605f94185216dde0465e68b9d57c20dacbc"
        );
    }

    #[test]
    fn only_right_password_matches_and_salts_differ() {
        let salt = PasswordHash::random_salt();
        let other = PasswordHash::random_salt();
        assert_ne!(salt, other);
        let hash = PasswordHash::derive("right one", &salt, 1000);
        assert!(PasswordHash::matches("right one", &salt, 1000, &hash));
        for wrong in ["wrong one", "right one ", "", "Right one"] {
            assert!(!PasswordHash::matches(wrong, &salt, 1000, &hash), "{wrong}");
        }
        assert!(!PasswordHash::matches("right one", &other, 1000, &hash));
        assert!(!PasswordHash::matches("right one", &salt, 1000, &hash[..16]));
    }

    #[test]
    fn public_panel_asks_for_longer_admin_password() {
        assert_eq!(PasswordHash::minimum_length(false), 8);
        assert_eq!(PasswordHash::minimum_length(true), 12);
        assert!(PasswordHash::MIN_LENGTH_PUBLIC > PasswordHash::MIN_LENGTH);
    }
}
