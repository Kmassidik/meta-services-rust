//! At-rest AES-256-GCM encryption and HKDF-SHA256 + HMAC-SHA256 keyed signatures (`SecretBox.swift`).
//!
//! Matches Apple CryptoKit byte-for-byte:
//! - `seal` / `open`: `base64url_nopad(12-byte nonce || ciphertext || 16-byte GCM tag)` with empty AAD.
//! - `signature`: `HKDF<SHA256>(ikm = key, salt = "", info = purpose, L = 32)` -> `HMAC<SHA256>(subkey, subject)` -> 64-char lowercase hex.

use crate::tokens::{base64url, base64url_decode, random_bytes};
use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Key, Nonce};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use sha2::Sha256;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use thiserror::Error;
use zeroize::Zeroize;

/// Contract version reported on `X-MetaService-Contract` headers (`ContractVersion.current`).
pub const CONTRACT_VERSION: &str = "1.3.0";

/// Required symmetric key length in bytes (256-bit AES-GCM / HKDF IKM).
pub const KEY_BYTES: usize = 32;

/// AES-GCM standard nonce size in bytes (96-bit).
pub const NONCE_BYTES: usize = 12;

/// AES-GCM authentication tag size in bytes (128-bit).
pub const TAG_BYTES: usize = 16;

/// Required POSIX file mode for `root.key`.
const PRIVATE_KEY_FILE_MODE: u32 = 0o600;

/// Group/other permission mask forbidden on `root.key`.
const GROUP_OTHER_MODE_MASK: u32 = 0o077;

type HmacSha256 = Hmac<Sha256>;

/// Errors returned by `SecretBox` operations (`SecretBoxError` in Swift).
#[derive(Debug, Error, Clone, Copy, PartialEq, Eq)]
pub enum SecretBoxError {
    /// Key file could not be read/written or did not decode to 32 bytes.
    #[error("bad key file")]
    BadKeyFile,
    /// Key file is accessible to group or other users (`mode & 0o077 != 0`).
    #[error("key file has overly permissive permissions")]
    LooseKeyFile,
    /// Ciphertext could not be sealed or authenticated/opened.
    #[error("cannot open sealed value")]
    CannotOpen,
}

/// Encrypts small secrets at rest (AES-256-GCM) and derives purpose-bound HMAC signatures.
///
/// Key bytes are zeroized on drop.
#[derive(Clone)]
pub struct SecretBox {
    key: [u8; KEY_BYTES],
}

impl Drop for SecretBox {
    fn drop(&mut self) {
        self.key.zeroize();
    }
}

impl std::fmt::Debug for SecretBox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretBox").finish_non_exhaustive()
    }
}

impl SecretBox {
    /// Required key size in bytes (`32`).
    pub const KEY_BYTES: usize = KEY_BYTES;

    /// Constructs a `SecretBox` from raw 32-byte key material.
    pub fn from_key_bytes(bytes: &[u8]) -> Result<Self, SecretBoxError> {
        let Ok(key) = <[u8; KEY_BYTES]>::try_from(bytes) else {
            return Err(SecretBoxError::BadKeyFile);
        };
        Ok(Self { key })
    }

    /// Loads an existing `0600` base64url key file or creates a fresh 32-byte key file atomically with mode `0600`.
    pub fn load_or_create(path: &Path) -> Result<Self, SecretBoxError> {
        if !path.exists() {
            return Self::create_new_key_file(path);
        }
        let metadata = fs::metadata(path).map_err(|_| SecretBoxError::BadKeyFile)?;
        if metadata.permissions().mode() & GROUP_OTHER_MODE_MASK != 0 {
            return Err(SecretBoxError::LooseKeyFile);
        }
        let raw = fs::read_to_string(path).map_err(|_| SecretBoxError::BadKeyFile)?;
        let trimmed = raw.trim();
        let Some(mut decoded) = base64url_decode(trimmed) else {
            return Err(SecretBoxError::BadKeyFile);
        };
        let result = Self::from_key_bytes(&decoded);
        decoded.zeroize();
        result
    }

    fn create_new_key_file(path: &Path) -> Result<Self, SecretBoxError> {
        let mut bytes = random_bytes(KEY_BYTES);
        let encoded = base64url(&bytes);
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(PRIVATE_KEY_FILE_MODE)
            .open(path)
            .map_err(|_| SecretBoxError::BadKeyFile)?;
        fs::set_permissions(path, fs::Permissions::from_mode(PRIVATE_KEY_FILE_MODE))
            .map_err(|_| SecretBoxError::BadKeyFile)?;
        file.write_all(encoded.as_bytes())
            .map_err(|_| SecretBoxError::BadKeyFile)?;
        file.sync_all().map_err(|_| SecretBoxError::BadKeyFile)?;
        let result = Self::from_key_bytes(&bytes);
        bytes.zeroize();
        result
    }

    /// Encrypts UTF-8 `plaintext` with AES-256-GCM using a fresh 12-byte random nonce.
    ///
    /// Output format: unpadded base64url of `nonce (12B) || ciphertext || tag (16B)` (empty AAD).
    pub fn seal(&self, plaintext: &str) -> Result<String, SecretBoxError> {
        let nonce_bytes = random_bytes(NONCE_BYTES);
        self.seal_with_nonce(plaintext, &nonce_bytes)
    }

    /// Deterministic seal helper (used internally and for CryptoKit vector verification).
    pub fn seal_with_nonce(
        &self,
        plaintext: &str,
        nonce_bytes: &[u8],
    ) -> Result<String, SecretBoxError> {
        if nonce_bytes.len() != NONCE_BYTES {
            return Err(SecretBoxError::CannotOpen);
        }
        let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&self.key));
        let nonce = Nonce::from_slice(nonce_bytes);
        let ciphertext_and_tag = cipher
            .encrypt(nonce, plaintext.as_bytes())
            .map_err(|_| SecretBoxError::CannotOpen)?;
        let mut combined = Vec::with_capacity(NONCE_BYTES + ciphertext_and_tag.len());
        combined.extend_from_slice(nonce_bytes);
        combined.extend_from_slice(&ciphertext_and_tag);
        Ok(base64url(&combined))
    }

    /// Decrypts and authenticates an unpadded (or padded) base64url AES-256-GCM combined payload.
    ///
    /// Matches Swift `String(decoding: plain, as: UTF8.self)` (valid UTF-8 or replacement if needed,
    /// though sealed inputs are UTF-8 strings).
    pub fn open(&self, sealed: &str) -> Result<String, SecretBoxError> {
        let Some(combined) = base64url_decode(sealed) else {
            return Err(SecretBoxError::CannotOpen);
        };
        if combined.len() < NONCE_BYTES + TAG_BYTES {
            return Err(SecretBoxError::CannotOpen);
        }
        let (nonce_bytes, ciphertext_and_tag) = combined.split_at(NONCE_BYTES);
        let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&self.key));
        let nonce = Nonce::from_slice(nonce_bytes);
        let plain = cipher
            .decrypt(nonce, ciphertext_and_tag)
            .map_err(|_| SecretBoxError::CannotOpen)?;
        Ok(String::from_utf8_lossy(&plain).into_owned())
    }

    /// Derives a 32-byte subkey via `HKDF-SHA256(ikm: key, salt: "", info: purpose)` and returns
    /// the 64-character lowercase hex `HMAC-SHA256(subkey, subject)`.
    ///
    /// Note: passing `Some(&[])` (or `None`) to `Hkdf::<Sha256>::new` uses RFC 5869's 32-zero-byte
    /// default salt, matching Apple CryptoKit `HKDF<SHA256>.deriveKey(inputKeyMaterial:info:outputByteCount:)`.
    pub fn signature(&self, subject: &str, purpose: &str) -> String {
        let hk = Hkdf::<Sha256>::new(Some(&[]), &self.key);
        let mut subkey = [0u8; KEY_BYTES];
        hk.expand(purpose.as_bytes(), &mut subkey)
            .expect("32-byte HKDF-SHA256 expand never exceeds 255 * HashLen");
        let mut mac =
            <HmacSha256 as KeyInit>::new_from_slice(&subkey).expect("HMAC accepts any key length");
        mac.update(subject.as_bytes());
        let tag = mac.finalize().into_bytes();
        subkey.zeroize();
        hex::encode(tag)
    }
}
