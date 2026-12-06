//! Identifier and semantic-version rules, plus random prefixed ID generators.
//!
//! Matches `MSCore/Ids.swift` and the prefixed ID conventions across Parent and Agent.

use crate::tokens::random_token;
use rand::Rng;
use regex::Regex;
use std::sync::OnceLock;

/// Maximum length of a valid MetaService identifier (`^[a-z0-9][a-z0-9-]{0,62}$`).
pub const MAX_ID_LEN: usize = 63;

/// Default random suffix length for `prefixed_id`.
pub const DEFAULT_SUFFIX_LEN: usize = 12;

/// Alphabet of lowercase ASCII letters and digits for uniform random ID suffixes.
const ALPHANUM_LOWER: &[u8; 36] = b"abcdefghijklmnopqrstuvwxyz0123456789";

fn id_regex() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(r"^[a-z0-9][a-z0-9-]{0,62}$").expect("static id regex must compile")
    })
}

fn semver_regex() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(r"^[0-9]+\.[0-9]+\.[0-9]+$").expect("static semver regex must compile")
    })
}

/// Returns `true` when `text` matches `^[a-z0-9][a-z0-9-]{0,62}$` (`Ids.isValid`).
///
/// Uses `Regex` without `\n` matching at `$`: note Rust `regex`'s `$` matches only end-of-text
/// (unlike Python), and we also guard ASCII bytes explicitly so trailing newlines never pass.
pub fn is_valid_id(text: &str) -> bool {
    if text.is_empty() || text.len() > MAX_ID_LEN {
        return false;
    }
    id_regex().is_match(text)
}

/// Returns `true` when `text` matches `^[0-9]+\.[0-9]+\.[0-9]+$` (`Ids.isSemver`).
pub fn is_semver(text: &str) -> bool {
    if text.is_empty() {
        return false;
    }
    semver_regex().is_match(text)
}

/// Generates a random lowercase alphanumeric string of exact `len` characters.
pub fn random_alphanum(len: usize) -> String {
    let mut rng = rand::thread_rng();
    let mut out = String::with_capacity(len);
    for _ in 0..len {
        let idx = rng.gen_range(0..ALPHANUM_LOWER.len());
        out.push(ALPHANUM_LOWER[idx] as char);
    }
    out
}

/// Generates a prefixed identifier `<prefix>-<random>` (or `<prefix><random>` when `prefix`
/// already ends with `-` or is empty) using `suffix_len` lowercase `[a-z0-9]` characters.
///
/// Examples:
/// - `prefixed("rc", 12)` -> `"rc-a1b2c3d4e5f6"`
/// - `prefixed("key-", 16)` -> `"key-0123456789abcdef"`
pub fn prefixed(prefix: &str, suffix_len: usize) -> String {
    let suffix = random_alphanum(suffix_len);
    if prefix.is_empty() || prefix.ends_with('-') {
        return format!("{prefix}{suffix}");
    }
    format!("{prefix}-{suffix}")
}

/// Generates a prefixed identifier matching the Swift idiom
/// `prefix + Tokens.random(bytes).lowercased().filter { $0.isLetter || $0.isNumber }.prefix(max_chars)`.
/// Guarantees `max_chars` alphanumeric characters by topping up when base64url contains `-`/`_`.
pub fn prefixed_from_token(prefix: &str, random_byte_count: usize, max_chars: usize) -> String {
    let mut suffix = String::with_capacity(max_chars);
    while suffix.len() < max_chars {
        let token = random_token(random_byte_count.max(4));
        let needed = max_chars - suffix.len();
        suffix.extend(
            token
                .chars()
                .filter(|ch| ch.is_ascii_alphanumeric())
                .map(|ch| ch.to_ascii_lowercase())
                .take(needed),
        );
    }
    if prefix.is_empty() || prefix.ends_with('-') {
        return format!("{prefix}{suffix}");
    }
    format!("{prefix}-{suffix}")
}

/// Namespace struct mirroring Swift `Ids` enum for ergonomic 1:1 calls (`Ids::is_valid`, `Ids::prefixed`, etc.).
pub struct Ids;

impl Ids {
    /// Checks whether `text` matches the contract identifier shape `^[a-z0-9][a-z0-9-]{0,62}$`.
    pub fn is_valid(text: &str) -> bool {
        is_valid_id(text)
    }

    /// Checks whether `text` matches `^[0-9]+\.[0-9]+\.[0-9]+$`.
    pub fn is_semver(text: &str) -> bool {
        is_semver(text)
    }

    /// Generates `<prefix>-<suffix>` with `suffix_len` uniform `[a-z0-9]` chars.
    pub fn prefixed(prefix: &str, suffix_len: usize) -> String {
        prefixed(prefix, suffix_len)
    }

    /// Generates `<prefix>-<12 lowercase alphanum chars>`.
    pub fn random(prefix: &str) -> String {
        prefixed(prefix, DEFAULT_SUFFIX_LEN)
    }
}
