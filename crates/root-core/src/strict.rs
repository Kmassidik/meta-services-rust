//! Strict JSON object reader, ID rules, and shell quoting shared across `root-core`.

use regex::Regex;
use serde_json::{Map, Value};
use std::collections::HashSet;
use std::ops::RangeInclusive;
use std::sync::OnceLock;

/// Plain-language validation failure returned when an input violates contract rules.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct InputError {
    pub message: String,
}

impl InputError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

const DEFAULT_MAX_STRING_LEN: usize = 256;
const ID_MIN_LEN: usize = 1;
const ID_MAX_LEN: usize = 63;
const CHOICE_MAX_LEN: usize = 64;
const MAX_SAFE_JSON_INT_F64: f64 = 9e15;

fn id_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\A[a-z0-9][a-z0-9-]{0,62}\z").expect("valid id regex"))
}

fn semver_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\A[0-9]+\.[0-9]+\.[0-9]+\z").expect("valid semver regex"))
}

/// Identifier and semantic version rules shared across machines, workloads, and commands.
pub struct Ids;

impl Ids {
    pub fn is_valid(text: &str) -> bool {
        id_regex().is_match(text)
    }

    pub fn is_semver(text: &str) -> bool {
        semver_regex().is_match(text)
    }
}

/// Shell single-quote helper (`'...'` with `'` escaped as `'\''`).
pub struct Shell;

impl Shell {
    pub fn quote(text: &str) -> String {
        format!("'{}'", text.replace('\'', "'\\''"))
    }
}

/// Strict JSON object reader: unknown keys are refused, and every field is checked for type, size, and shape.
#[derive(Debug, Clone)]
pub struct StrictObject {
    values: Map<String, Value>,
    path: String,
}

impl StrictObject {
    pub fn from_slice(data: &[u8], allowed: &[&str]) -> Result<Self, InputError> {
        let parsed: Value = serde_json::from_slice(data)
            .map_err(|_| InputError::new("body must be a JSON object"))?;
        Self::from_value(&parsed, allowed)
    }

    pub fn from_value(value: &Value, allowed: &[&str]) -> Result<Self, InputError> {
        let Some(map) = value.as_object() else {
            return Err(InputError::new("body must be a JSON object"));
        };
        Self::from_map(map.clone(), allowed, String::new())
    }

    fn from_map(values: Map<String, Value>, allowed: &[&str], path: String) -> Result<Self, InputError> {
        let allowed_set: HashSet<&str> = allowed.iter().copied().collect();
        let mut extras: Vec<&String> = values
            .keys()
            .filter(|k| !allowed_set.contains(k.as_str()))
            .collect();
        extras.sort();
        if let Some(extra) = extras.first() {
            return Err(InputError::new(format!("unknown field {path}{extra}")));
        }
        Ok(Self { values, path })
    }

    pub fn has(&self, key: &str) -> bool {
        matches!(self.values.get(key), Some(v) if !v.is_null())
    }

    pub fn is_null(&self, key: &str) -> bool {
        matches!(self.values.get(key), Some(Value::Null))
    }

    pub fn keys(&self) -> Vec<String> {
        let mut list: Vec<String> = self.values.keys().cloned().collect();
        list.sort();
        list
    }

    pub fn string(
        &self,
        key: &str,
        pattern: Option<&Regex>,
        min_length: usize,
        max_length: usize,
    ) -> Result<String, InputError> {
        let Some(Value::String(text)) = self.values.get(key) else {
            return Err(InputError::new(format!("{}{key} must be a string", self.path)));
        };
        let char_count = text.chars().count();
        if !(min_length..=max_length).contains(&char_count) {
            return Err(InputError::new(format!("{}{key} has a bad length", self.path)));
        }
        let matches_pattern = pattern.map_or(true, |re| re.is_match(text));
        if !matches_pattern {
            return Err(InputError::new(format!("{}{key} has a bad shape", self.path)));
        }
        Ok(text.clone())
    }

    pub fn simple_string(&self, key: &str, max_length: usize) -> Result<String, InputError> {
        self.string(key, None, 0, max_length)
    }

    pub fn optional_string(&self, key: &str, max_length: usize) -> Result<Option<String>, InputError> {
        if !self.has(key) {
            return Ok(None);
        }
        self.string(key, None, 0, max_length).map(Some)
    }

    pub fn default_optional_string(&self, key: &str) -> Result<Option<String>, InputError> {
        self.optional_string(key, DEFAULT_MAX_STRING_LEN)
    }

    pub fn id(&self, key: &str) -> Result<String, InputError> {
        let text = self.string(key, None, ID_MIN_LEN, ID_MAX_LEN)?;
        if !Ids::is_valid(&text) {
            return Err(InputError::new(format!("{}{key} is not a valid id", self.path)));
        }
        Ok(text)
    }

    pub fn int(&self, key: &str, range: RangeInclusive<i64>) -> Result<i64, InputError> {
        let whole = self.read_whole_number(key)?;
        if !range.contains(&whole) {
            return Err(InputError::new(format!("{}{key} is out of range", self.path)));
        }
        Ok(whole)
    }

    fn read_whole_number(&self, key: &str) -> Result<i64, InputError> {
        let err = || InputError::new(format!("{}{key} must be a whole number", self.path));
        let Some(Value::Number(num)) = self.values.get(key) else {
            return Err(err());
        };
        if let Some(i) = num.as_i64() {
            return check_safe_int(i, err);
        }
        let Some(f) = num.as_f64() else {
            return Err(err());
        };
        if !f.is_finite() || f != f.round() || f.abs() >= MAX_SAFE_JSON_INT_F64 {
            return Err(err());
        }
        Ok(f as i64)
    }

    pub fn double(&self, key: &str, range: RangeInclusive<f64>) -> Result<f64, InputError> {
        let Some(Value::Number(num)) = self.values.get(key) else {
            return Err(InputError::new(format!("{}{key} must be a number", self.path)));
        };
        let Some(val) = num.as_f64() else {
            return Err(InputError::new(format!("{}{key} must be a number", self.path)));
        };
        if !val.is_finite() {
            return Err(InputError::new(format!("{}{key} must be a number", self.path)));
        }
        if !range.contains(&val) {
            return Err(InputError::new(format!("{}{key} is out of range", self.path)));
        }
        Ok(val)
    }

    pub fn bool(&self, key: &str) -> Result<bool, InputError> {
        let Some(Value::Bool(flag)) = self.values.get(key) else {
            return Err(InputError::new(format!("{}{key} must be true or false", self.path)));
        };
        Ok(*flag)
    }

    pub fn choice(&self, key: &str, options: &[&str]) -> Result<String, InputError> {
        let text = self.string(key, None, 0, CHOICE_MAX_LEN)?;
        if !options.contains(&text.as_str()) {
            return Err(InputError::new(format!("{}{key} is not an allowed value", self.path)));
        }
        Ok(text)
    }

    pub fn object(&self, key: &str, allowed: &[&str]) -> Result<StrictObject, InputError> {
        let Some(Value::Object(child)) = self.values.get(key) else {
            return Err(InputError::new(format!("{}{key} must be an object", self.path)));
        };
        StrictObject::from_map(child.clone(), allowed, format!("{}{key}/", self.path))
    }

    pub fn strings(
        &self,
        key: &str,
        max_count: usize,
        pattern: &Regex,
        max_length: usize,
    ) -> Result<Vec<String>, InputError> {
        let Some(Value::Array(list)) = self.values.get(key) else {
            return Err(InputError::new(format!("{}{key} must be a list", self.path)));
        };
        if list.len() > max_count {
            return Err(InputError::new(format!("{}{key} has too many items", self.path)));
        }
        list.iter()
            .enumerate()
            .map(|(index, item)| self.validate_list_string(key, index, item, pattern, max_length))
            .collect()
    }

    fn validate_list_string(
        &self,
        key: &str,
        index: usize,
        item: &Value,
        pattern: &Regex,
        max_length: usize,
    ) -> Result<String, InputError> {
        let Some(text) = item.as_str() else {
            return Err(InputError::new(format!("{}{key}/{index} has a bad shape", self.path)));
        };
        if text.chars().count() > max_length || !pattern.is_match(text) {
            return Err(InputError::new(format!("{}{key}/{index} has a bad shape", self.path)));
        }
        Ok(text.to_string())
    }

    pub fn objects(
        &self,
        key: &str,
        allowed: &[&str],
        max_count: usize,
    ) -> Result<Vec<StrictObject>, InputError> {
        let Some(Value::Array(list)) = self.values.get(key) else {
            return Err(InputError::new(format!("{}{key} must be a list", self.path)));
        };
        if list.len() > max_count {
            return Err(InputError::new(format!("{}{key} has too many items", self.path)));
        }
        list.iter()
            .enumerate()
            .map(|(index, item)| {
                let Some(child) = item.as_object() else {
                    return Err(InputError::new(format!("{}{key}/{index} must be an object", self.path)));
                };
                StrictObject::from_map(child.clone(), allowed, format!("{}{key}/{index}/", self.path))
            })
            .collect()
    }
}

fn check_safe_int<F: FnOnce() -> InputError>(value: i64, make_err: F) -> Result<i64, InputError> {
    if (value as f64).abs() >= MAX_SAFE_JSON_INT_F64 {
        return Err(make_err());
    }
    Ok(value)
}
