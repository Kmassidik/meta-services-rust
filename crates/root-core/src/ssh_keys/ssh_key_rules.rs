//! Strict OpenSSH public key parser, wire-format verifier, RSA strength check, and SHA-256 fingerprint (`SshKeyRules.swift`).

use crate::strict::InputError;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use base64::Engine;
use sha2::{Digest, Sha256};

const FIRST_PRINTABLE: u32 = 0x20;
const DELETE_CHAR: u32 = 0x7F;
const LENGTH_PREFIX_BYTES: usize = 4;
const BITS_PER_BYTE: usize = 8;
const RSA_FIELD_COUNT: usize = 3;
const RSA_MODULUS_FIELD: usize = 2;

/// Normalized OpenSSH public key that passed wire-format and strength checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSshKey {
    pub key_type: String,
    pub blob: String,
    pub comment: String,
    pub fingerprint: String,
}

impl ParsedSshKey {
    pub fn new(
        key_type: impl Into<String>,
        blob: impl Into<String>,
        comment: impl Into<String>,
        fingerprint: impl Into<String>,
    ) -> Self {
        Self {
            key_type: key_type.into(),
            blob: blob.into(),
            comment: comment.into(),
            fingerprint: fingerprint.into(),
        }
    }

    pub fn line(&self) -> String {
        if self.comment.is_empty() {
            format!("{} {}", self.key_type, self.blob)
        } else {
            format!("{} {} {}", self.key_type, self.blob, self.comment)
        }
    }
}

/// Strict validation rules for `authorized_keys` entries.
pub struct SshKeyRules;

impl SshKeyRules {
    pub const MAX_LINE_CHARACTERS: usize = 800;
    pub const MAX_COMMENT_CHARACTERS: usize = 64;
    pub const MAX_KEYS_PER_VM: usize = 20;
    pub const MIN_RSA_BITS: usize = 2048;
    pub const RSA_TYPE: &'static str = "ssh-rsa";
    pub const ALLOWED_TYPES: [&'static str; 6] = [
        "ssh-ed25519",
        "ecdsa-sha2-nistp256",
        "ecdsa-sha2-nistp384",
        "ecdsa-sha2-nistp521",
        Self::RSA_TYPE,
        "sk-ssh-ed25519@openssh.com",
    ];
    pub const OPTIONS_MESSAGE: &'static str = "Options such as command= or from= are not allowed. Paste only the public key itself, starting with its type, for example ssh-ed25519.";
    const TYPE_PREFIXES: [&'static str; 3] = ["ssh-", "ecdsa-", "sk-"];

    pub fn parse(text: &str) -> Result<ParsedSshKey, InputError> {
        require_one_clean_line(text)?;
        let parts: Vec<&str> = text.split(' ').collect();
        let key_type = require_key_type(parts[0])?;
        if !(2..=3).contains(&parts.len()) || parts.contains(&"") {
            return Err(InputError::new(
                "The key must look like: type, one space, the key, and optionally one space and a short comment. A comment may not contain spaces.",
            ));
        }
        let blob_bytes = decode_blob(parts[1])?;
        let comment = if parts.len() == 3 { parts[2] } else { "" };
        require_comment(comment)?;
        let fields = read_fields(&blob_bytes, key_type)?;
        require_rsa_strength(key_type, &fields)?;
        Ok(ParsedSshKey::new(
            key_type,
            parts[1],
            comment,
            Self::fingerprint(&blob_bytes),
        ))
    }

    pub fn fingerprint(blob: &[u8]) -> String {
        let digest = Sha256::digest(blob);
        format!("SHA256:{}", STANDARD_NO_PAD.encode(digest))
    }
}

fn require_one_clean_line(text: &str) -> Result<(), InputError> {
    let all_printable = text.chars().all(|c| {
        let v = c as u32;
        v >= FIRST_PRINTABLE && v != DELETE_CHAR
    });
    if !all_printable {
        return Err(InputError::new(
            "The key must be a single line with no line breaks or control characters.",
        ));
    }
    if text.chars().count() > SshKeyRules::MAX_LINE_CHARACTERS {
        return Err(InputError::new(format!(
            "The key is too long: at most {} characters.",
            SshKeyRules::MAX_LINE_CHARACTERS
        )));
    }
    if text.starts_with(' ') || text.ends_with(' ') {
        return Err(InputError::new(
            "Remove the spaces at the start or end of the key.",
        ));
    }
    Ok(())
}

fn require_key_type(declared: &str) -> Result<&str, InputError> {
    if SshKeyRules::ALLOWED_TYPES.contains(&declared) {
        return Ok(declared);
    }
    if !SshKeyRules::TYPE_PREFIXES.iter().any(|p| declared.starts_with(p)) {
        return Err(InputError::new(SshKeyRules::OPTIONS_MESSAGE));
    }
    Err(InputError::new(
        "This key type is not supported. Use ssh-ed25519, ecdsa-sha2-nistp256/384/521, ssh-rsa (2048 bits or more) or sk-ssh-ed25519@openssh.com.",
    ))
}

fn require_comment(comment: &str) -> Result<(), InputError> {
    let valid_chars = comment.chars().all(|c| {
        c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '@' | '+' | ':' | '-')
    });
    if comment.chars().count() > SshKeyRules::MAX_COMMENT_CHARACTERS || !valid_chars {
        return Err(InputError::new(format!(
            "The comment may only hold letters, digits and . _ @ + : - (at most {} characters).",
            SshKeyRules::MAX_COMMENT_CHARACTERS
        )));
    }
    Ok(())
}

fn decode_blob(text: &str) -> Result<Vec<u8>, InputError> {
    let err = || {
        InputError::new("The key part is not valid base64. Paste the whole public key without changes.")
    };
    let valid_b64_chars = text
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='));
    if !valid_b64_chars {
        return Err(err());
    }
    let decoded = STANDARD.decode(text).map_err(|_| err())?;
    if STANDARD.encode(&decoded) != text {
        return Err(err());
    }
    Ok(decoded)
}

fn damaged_error() -> InputError {
    InputError::new("The key is damaged or cut short. Paste the whole public key without changes.")
}

fn read_fields<'a>(blob: &'a [u8], declared_type: &str) -> Result<Vec<&'a [u8]>, InputError> {
    let mut fields = Vec::new();
    let mut offset = 0;
    while offset < blob.len() {
        if offset + LENGTH_PREFIX_BYTES > blob.len() {
            return Err(damaged_error());
        }
        let mut len_bytes = [0u8; LENGTH_PREFIX_BYTES];
        len_bytes.copy_from_slice(&blob[offset..offset + LENGTH_PREFIX_BYTES]);
        let length = u32::from_be_bytes(len_bytes) as usize;
        offset += LENGTH_PREFIX_BYTES;
        if length > blob.len() - offset {
            return Err(damaged_error());
        }
        fields.push(&blob[offset..offset + length]);
        offset += length;
    }
    let Some(&first) = fields.first() else {
        return Err(damaged_error());
    };
    if fields.len() <= 1 {
        return Err(damaged_error());
    }
    if std::str::from_utf8(first).ok() != Some(declared_type) {
        return Err(InputError::new(format!(
            "The key is not a {declared_type} key: the type written in front of it does not match the key."
        )));
    }
    Ok(fields)
}

fn require_rsa_strength(key_type: &str, fields: &[&[u8]]) -> Result<(), InputError> {
    if key_type != SshKeyRules::RSA_TYPE {
        return Ok(());
    }
    if fields.len() != RSA_FIELD_COUNT {
        return Err(damaged_error());
    }
    let raw_mod = fields[RSA_MODULUS_FIELD];
    let first_non_zero = raw_mod.iter().position(|&b| b != 0).ok_or_else(damaged_error)?;
    let modulus = &raw_mod[first_non_zero..];
    let top = modulus[0];
    let bits = (modulus.len() - 1) * BITS_PER_BYTE + (BITS_PER_BYTE - top.leading_zeros() as usize);
    if bits < SshKeyRules::MIN_RSA_BITS {
        return Err(InputError::new(format!(
            "This RSA key is too weak ({bits} bits). Use at least {} bits, or an ed25519 key.",
            SshKeyRules::MIN_RSA_BITS
        )));
    }
    Ok(())
}

#[cfg(test)]
#[path = "ssh_key_rules_tests.rs"]
mod tests;
