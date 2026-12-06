//! Cryptographically secure random bytes, base64url encoding/decoding, SHA-256 hex,
//! and constant-time equality (`RandomBytes.swift` + `Tokens.swift`).

use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use rand::rngs::OsRng;
use rand::RngCore;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

/// Default byte count for `random_token_default` (`Tokens.defaultBytes = 32` -> 43 base64url chars).
pub const DEFAULT_TOKEN_BYTES: usize = 32;

/// Fills `buffer` with cryptographically secure random bytes from the OS CSPRNG.
pub fn fill_random_bytes(buffer: &mut [u8]) {
    OsRng.fill_bytes(buffer);
}

/// Returns a `Vec<u8>` of `count` cryptographically secure random bytes.
pub fn random_bytes(count: usize) -> Vec<u8> {
    let mut buffer = vec![0u8; count];
    fill_random_bytes(&mut buffer);
    buffer
}

/// Encodes bytes as unpadded URL-safe Base64 (`-` and `_`, no `=`).
pub fn base64url(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Decodes unpadded or `=`-padded base64url text into raw bytes.
///
/// Mirrors `SecretBox.decode` in Swift: rejects standard `+`/`/` characters that are not
/// valid base64url, accepts 0..=2 `=` padding characters when total padded length is a multiple of 4,
/// and rejects non-ASCII or malformed inputs.
pub fn base64url_decode(text: &str) -> Option<Vec<u8>> {
    if text.bytes().any(|b| b == b'+' || b == b'/') {
        return None;
    }
    let stripped = text.trim_end_matches('=');
    let pad_count = text.len() - stripped.len();
    if pad_count > 2 {
        return None;
    }
    if pad_count > 0 && !text.len().is_multiple_of(4) {
        return None;
    }
    if stripped.len() % 4 == 1 {
        return None;
    }
    let mut standard = stripped.replace('-', "+").replace('_', "/");
    let needed_pad = (4 - (standard.len() % 4)) % 4;
    for _ in 0..needed_pad {
        standard.push('=');
    }
    STANDARD.decode(standard.as_bytes()).ok()
}

/// Generates a random unpadded base64url token from `byte_count` random bytes.
pub fn random_token(byte_count: usize) -> String {
    let bytes = random_bytes(byte_count);
    base64url(&bytes)
}

/// Generates a 32-byte (43-character unpadded base64url) random token (`Tokens.random()`).
pub fn random_token_default() -> String {
    random_token(DEFAULT_TOKEN_BYTES)
}

/// Computes the 64-character lowercase hex SHA-256 digest of `input` (`AsRef<[u8]>` accepts `&str` and `&[u8]`).
pub fn sha256_hex<T: AsRef<[u8]>>(input: T) -> String {
    let digest = Sha256::digest(input.as_ref());
    hex::encode(digest)
}

/// Timing-safe equality check over byte slices or strings using `subtle::ConstantTimeEq`.
///
/// Safely handles differing lengths without early-aborting byte-by-byte comparison on prefix match:
/// compares against a slice of matching length (or empty) and folds length equality in constant time.
pub fn constant_time_eq<A: AsRef<[u8]>, B: AsRef<[u8]>>(left: A, right: B) -> bool {
    let a = left.as_ref();
    let b = right.as_ref();
    let len_eq = a.len().ct_eq(&b.len());
    let compare_rhs = if a.len() == b.len() { b } else { a };
    let bytes_eq = a.ct_eq(compare_rhs);
    let valid_choice = len_eq & bytes_eq;
    bool::from(valid_choice)
}

/// Namespace struct mirroring Swift `Tokens` for ergonomic 1:1 calls.
pub struct Tokens;

impl Tokens {
    /// Default number of random bytes per token (`32`).
    pub const DEFAULT_BYTES: usize = DEFAULT_TOKEN_BYTES;

    /// Generates a 32-byte random base64url token.
    pub fn random() -> String {
        random_token_default()
    }

    /// Generates a `byte_count`-byte random base64url token.
    pub fn random_with_bytes(byte_count: usize) -> String {
        random_token(byte_count)
    }

    /// Computes 64-char lowercase hex SHA-256.
    pub fn sha256_hex<T: AsRef<[u8]>>(input: T) -> String {
        sha256_hex(input)
    }

    /// Encodes bytes as unpadded base64url.
    pub fn base64url(bytes: &[u8]) -> String {
        base64url(bytes)
    }

    /// Decodes base64url (padded or unpadded).
    pub fn base64url_decode(text: &str) -> Option<Vec<u8>> {
        base64url_decode(text)
    }

    /// Constant-time equality comparison.
    pub fn constant_time_eq<A: AsRef<[u8]>, B: AsRef<[u8]>>(left: A, right: B) -> bool {
        constant_time_eq(left, right)
    }
}
