//! Shared MetaService primitives (`crates/ms-core`), ported 1:1 from `MSCore` Swift:
//! - [`clock`]: `Clock` trait, `SystemClock`, `ManualClock`, and `iso8601_utc`.
//! - [`ids`]: `Ids::is_valid`, `Ids::is_semver`, `Ids::prefixed`, and random ID generators.
//! - [`tokens`]: `random_bytes`, `base64url`, `base64url_decode`, `random_token`, `sha256_hex`, `constant_time_eq`.
//! - [`secret_box`]: `CONTRACT_VERSION`, `SecretBox` (AES-256-GCM + HKDF-SHA256/HMAC-SHA256 matching CryptoKit).
//! - [`strict_object`]: `StrictObject` and `InputError` strict JSON validation.
//! - [`throttle`]: thread-safe fixed-window `Throttle`.
//! - [`untrusted_text`]: ANSI/OSC/control-character stripper and UTF-8-safe tailer.
//! - [`command_runner`]: shell-free async & sync subprocess runner with timeout and output caps.

pub mod clock;
pub mod command_runner;
mod command_runner_sync;
pub mod ids;
pub mod secret_box;
pub mod strict_object;
pub mod throttle;
pub mod tokens;
pub mod untrusted_text;

#[cfg(test)]
mod tests_core;
#[cfg(test)]
mod tests_edge;
#[cfg(test)]
mod tests_more;
#[cfg(test)]
mod tests_strict_and_io;

pub use clock::{iso8601_utc, Clock, FixedClock, ManualClock, SystemClock};
pub use command_runner::{
    is_executable_file, run_raw_async, run_raw_sync, CommandFailure, CommandOutput, CommandRunner,
    CommandSpec, DEFAULT_STDERR_TAIL_BYTES, DEFAULT_STDOUT_MAX_BYTES,
};
pub use ids::{is_semver, is_valid_id, prefixed, prefixed_from_token, random_alphanum, Ids};
pub use secret_box::{SecretBox, SecretBoxError, CONTRACT_VERSION};
pub use strict_object::{InputError, StrictObject};
pub use throttle::{Throttle, DEFAULT_MAX_KEYS};
pub use tokens::{
    base64url, base64url_decode, constant_time_eq, fill_random_bytes, random_bytes, random_token,
    random_token_default, sha256_hex, Tokens, DEFAULT_TOKEN_BYTES,
};
pub use untrusted_text::{clean as clean_untrusted_text, sanitize_chars, tail, tail_bytes, UntrustedText};
