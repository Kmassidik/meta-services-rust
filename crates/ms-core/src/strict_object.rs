//! Strict JSON object parsing and field validation (`MSCore/StrictObject.swift`).
//!
//! Refuses unknown fields (sorted alphabetically, reporting the first unknown field with path),
//! distinguishes JSON booleans from numbers (`1`/`0`), distinguishes explicit `null` from omitted
//! keys, and measures string lengths in Unicode scalar values (`.chars().count()`).

use crate::ids::Ids;
use regex::Regex;
use serde_json::{Map, Value};
use std::collections::BTreeSet;
use std::fmt;
use std::ops::RangeInclusive;

/// Default maximum character count for `string` / `optional_string` (`256`).
pub const DEFAULT_MAX_STRING_LEN: usize = 256;

/// Maximum character count for `id` (`63`).
pub const ID_MAX_LEN: usize = 63;

/// Minimum character count for `id` (`1`).
pub const ID_MIN_LEN: usize = 1;

/// Maximum character count for `choice` (`64`).
pub const CHOICE_MAX_LEN: usize = 64;

/// IEEE-754 integer precision ceiling enforced by `StrictObject.int` (`abs(x) < 9e15`).
pub const MAX_SAFE_INT_ABS_F64: f64 = 9e15;

/// Strict validation error matching Swift `InputError(message)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputError(pub String);

impl InputError {
    /// Creates a new `InputError` with the given message.
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }

    /// Returns the error message slice.
    pub fn message(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for InputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for InputError {}

fn matches_whole(pattern: &Regex, text: &str) -> bool {
    let Some(mat) = pattern.find(text) else {
        return false;
    };
    mat.start() == 0 && mat.end() == text.len()
}

/// Strictly-checked JSON object (`StrictObject.swift`).
#[derive(Debug, Clone)]
pub struct StrictObject {
    values: Map<String, Value>,
    path: String,
}

impl StrictObject {
    /// Parses `data` as a JSON object and rejects any field not listed in `allowed`.
    ///
    /// Unknown keys are sorted lexicographically so the error is deterministic:
    /// `"unknown field <path><extra>"`.
    pub fn from_slice(data: &[u8], allowed: &[&str]) -> Result<Self, InputError> {
        let Ok(parsed) = serde_json::from_slice::<Value>(data) else {
            return Err(InputError("body must be a JSON object".to_string()));
        };
        let Value::Object(map) = parsed else {
            return Err(InputError("body must be a JSON object".to_string()));
        };
        Self::from_map(map, allowed, String::new())
    }

    /// Parses a `serde_json::Value` as a `StrictObject` at the root path.
    pub fn from_value(value: Value, allowed: &[&str]) -> Result<Self, InputError> {
        let Value::Object(map) = value else {
            return Err(InputError("body must be a JSON object".to_string()));
        };
        Self::from_map(map, allowed, String::new())
    }

    fn from_map(
        map: Map<String, Value>,
        allowed: &[&str],
        path: String,
    ) -> Result<Self, InputError> {
        let mut extras = BTreeSet::new();
        for key in map.keys() {
            if !allowed.contains(&key.as_str()) {
                extras.insert(key.as_str());
            }
        }
        if let Some(first_extra) = extras.iter().next() {
            return Err(InputError(format!("unknown field {path}{first_extra}")));
        }
        Ok(Self { values: map, path })
    }

    /// True when `key` is present AND its value is NOT JSON `null`.
    pub fn has(&self, key: &str) -> bool {
        let Some(val) = self.values.get(key) else {
            return false;
        };
        !val.is_null()
    }

    /// True when `key` is present and is an explicit JSON `null`.
    pub fn is_null(&self, key: &str) -> bool {
        matches!(self.values.get(key), Some(Value::Null))
    }

    /// All keys mentioned in the JSON object (whether `null` or not), sorted as a `BTreeSet<String>`.
    pub fn keys(&self) -> BTreeSet<String> {
        self.values.keys().cloned().collect()
    }

    /// Reads a required string field checked against `[min_len..=max_len]` (in `.chars().count()`)
    /// and an optional full-string `Regex` pattern.
    pub fn string(
        &self,
        key: &str,
        pattern: Option<&Regex>,
        max_len: usize,
        min_len: usize,
    ) -> Result<String, InputError> {
        let Some(Value::String(text)) = self.values.get(key) else {
            return Err(InputError(format!("{}{key} must be a string", self.path)));
        };
        let char_count = text.chars().count();
        if !(min_len..=max_len).contains(&char_count) {
            return Err(InputError(format!("{}{key} has a bad length", self.path)));
        }
        if let Some(re) = pattern {
            return self.check_string_pattern(key, text, re);
        }
        Ok(text.clone())
    }

    fn check_string_pattern(
        &self,
        key: &str,
        text: &str,
        re: &Regex,
    ) -> Result<String, InputError> {
        if !matches_whole(re, text) {
            return Err(InputError(format!("{}{key} has a bad shape", self.path)));
        }
        Ok(text.to_string())
    }

    /// Reads an optional string (`None` when absent or `null`, validated with `min_len = 0` otherwise).
    pub fn optional_string(&self, key: &str, max_len: usize) -> Result<Option<String>, InputError> {
        if !self.has(key) {
            return Ok(None);
        }
        self.string(key, None, max_len, 0).map(Some)
    }

    /// Reads a contract identifier (`1..=63` chars matching `Ids::is_valid`).
    pub fn id(&self, key: &str) -> Result<String, InputError> {
        let text = self.string(key, None, ID_MAX_LEN, ID_MIN_LEN)?;
        if !Ids::is_valid(&text) {
            return Err(InputError(format!("{}{key} is not a valid id", self.path)));
        }
        Ok(text)
    }

    /// Reads a whole integer in `range` (`abs < 9e15`, rejects booleans, strings, and fractional floats).
    pub fn int(&self, key: &str, range: RangeInclusive<i64>) -> Result<i64, InputError> {
        let whole_err = || InputError(format!("{}{key} must be a whole number", self.path));
        let Some(Value::Number(num)) = self.values.get(key) else {
            return Err(whole_err());
        };
        let parsed = Self::extract_whole_i64(num).ok_or_else(whole_err)?;
        if !range.contains(&parsed) {
            return Err(InputError(format!("{}{key} is out of range", self.path)));
        }
        Ok(parsed)
    }

    fn extract_whole_i64(num: &serde_json::Number) -> Option<i64> {
        if let Some(i) = num.as_i64() {
            return ((i as f64).abs() < MAX_SAFE_INT_ABS_F64).then_some(i);
        }
        if let Some(u) = num.as_u64() {
            return Self::u64_to_safe_i64(u);
        }
        let f = num.as_f64()?;
        if !f.is_finite() || f != f.round() || f.abs() >= MAX_SAFE_INT_ABS_F64 {
            return None;
        }
        Some(f as i64)
    }

    fn u64_to_safe_i64(u: u64) -> Option<i64> {
        if (u as f64) >= MAX_SAFE_INT_ABS_F64 {
            return None;
        }
        i64::try_from(u).ok()
    }

    /// Reads a finite floating-point number (or integer) in `range` (rejects booleans and strings).
    pub fn double(&self, key: &str, range: RangeInclusive<f64>) -> Result<f64, InputError> {
        let num_err = || InputError(format!("{}{key} must be a number", self.path));
        let Some(Value::Number(num)) = self.values.get(key) else {
            return Err(num_err());
        };
        let Some(val) = num.as_f64() else {
            return Err(num_err());
        };
        if !val.is_finite() {
            return Err(num_err());
        }
        if !range.contains(&val) {
            return Err(InputError(format!("{}{key} is out of range", self.path)));
        }
        Ok(val)
    }

    /// Reads a JSON boolean (`true` or `false`; rejects `1`/`0` and strings).
    pub fn bool(&self, key: &str) -> Result<bool, InputError> {
        let Some(Value::Bool(flag)) = self.values.get(key) else {
            return Err(InputError(format!(
                "{}{key} must be true or false",
                self.path
            )));
        };
        Ok(*flag)
    }

    /// Reads a string up to 64 chars that must be one of `options`.
    pub fn choice(&self, key: &str, options: &[&str]) -> Result<String, InputError> {
        let text = self.string(key, None, CHOICE_MAX_LEN, 0)?;
        if !options.contains(&text.as_str()) {
            return Err(InputError(format!(
                "{}{key} is not an allowed value",
                self.path
            )));
        }
        Ok(text)
    }

    /// Reads a nested JSON object whose keys must all be in `allowed`, advancing path to `<path><key>/`.
    pub fn object(&self, key: &str, allowed: &[&str]) -> Result<StrictObject, InputError> {
        let Some(Value::Object(child)) = self.values.get(key) else {
            return Err(InputError(format!("{}{key} must be an object", self.path)));
        };
        let child_path = format!("{}{key}/", self.path);
        Self::from_map(child.clone(), allowed, child_path)
    }

    /// Reads a JSON array of at most `max_count` strings, each `<= max_len` chars and matching `pattern`.
    pub fn strings(
        &self,
        key: &str,
        max_count: usize,
        pattern: &Regex,
        max_len: usize,
    ) -> Result<Vec<String>, InputError> {
        let Some(Value::Array(list)) = self.values.get(key) else {
            return Err(InputError(format!("{}{key} must be a list", self.path)));
        };
        if list.len() > max_count {
            return Err(InputError(format!(
                "{}{key} has too many items",
                self.path
            )));
        }
        let mut out = Vec::with_capacity(list.len());
        for (index, item) in list.iter().enumerate() {
            let valid = Self::validate_list_string(item, pattern, max_len);
            let Some(text) = valid else {
                return Err(InputError(format!(
                    "{}{key}/{index} has a bad shape",
                    self.path
                )));
            };
            out.push(text);
        }
        Ok(out)
    }

    fn validate_list_string(item: &Value, pattern: &Regex, max_len: usize) -> Option<String> {
        let Value::String(text) = item else {
            return None;
        };
        if text.chars().count() > max_len {
            return None;
        }
        if !matches_whole(pattern, text) {
            return None;
        }
        Some(text.clone())
    }

    /// Reads a JSON array of at most `max_count` strict objects, advancing path to `<path><key>/<index>/`.
    pub fn objects(
        &self,
        key: &str,
        allowed: &[&str],
        max_count: usize,
    ) -> Result<Vec<StrictObject>, InputError> {
        let Some(Value::Array(list)) = self.values.get(key) else {
            return Err(InputError(format!("{}{key} must be a list", self.path)));
        };
        if list.len() > max_count {
            return Err(InputError(format!(
                "{}{key} has too many items",
                self.path
            )));
        }
        let mut out = Vec::with_capacity(list.len());
        for (index, item) in list.iter().enumerate() {
            let Value::Object(child) = item else {
                return Err(InputError(format!(
                    "{}{key}/{index} must be an object",
                    self.path
                )));
            };
            let child_path = format!("{}{key}/{index}/", self.path);
            let parsed = Self::from_map(child.clone(), allowed, child_path)?;
            out.push(parsed);
        }
        Ok(out)
    }
}
