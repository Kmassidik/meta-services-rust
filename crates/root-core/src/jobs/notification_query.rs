//! Strict query and mark-as-read body parsers for `/api/notifications` (`NotificationQuery.swift`).

use serde_json::Value;
use std::collections::HashSet;
use std::ops::RangeInclusive;

/// Plain-language validation error for notification query/mark requests.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct NotificationQueryRefused {
    pub message: String,
}

impl NotificationQueryRefused {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

/// Validated `GET /api/notifications` query parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationQuery {
    pub page: i64,
    pub page_size: i64,
    pub unread_only: bool,
}

impl Default for NotificationQuery {
    fn default() -> Self {
        Self {
            page: 1,
            page_size: Self::DEFAULT_PAGE_SIZE,
            unread_only: false,
        }
    }
}

impl NotificationQuery {
    pub const MAX_PAGE_SIZE: i64 = 100;
    pub const DEFAULT_PAGE_SIZE: i64 = 25;
    pub const MAX_PAGE: i64 = 1_000_000;
    const ALLOWED: [&'static str; 3] = ["page", "page_size", "unread"];

    pub fn read<K: AsRef<str>, V: AsRef<str>>(
        pairs: &[(K, V)],
    ) -> Result<Self, NotificationQueryRefused> {
        let mut query = Self::default();
        let mut seen = HashSet::new();
        for (raw_name, raw_val) in pairs {
            let name = raw_name.as_ref();
            let value = raw_val.as_ref();
            if !Self::ALLOWED.contains(&name) {
                return Err(NotificationQueryRefused::new(format!(
                    "unknown parameter {name}"
                )));
            }
            if !seen.insert(name.to_string()) {
                return Err(NotificationQueryRefused::new(format!(
                    "{name} was sent more than once"
                )));
            }
            query.set(name, value)?;
        }
        Ok(query)
    }

    fn set(&mut self, name: &str, value: &str) -> Result<(), NotificationQueryRefused> {
        match name {
            "page" => self.page = parse_strict_number(value, name, 1..=Self::MAX_PAGE)?,
            "page_size" => {
                self.page_size = parse_strict_number(value, name, 1..=Self::MAX_PAGE_SIZE)?
            }
            _ => self.unread_only = parse_flag(value, name)?,
        }
        Ok(())
    }
}

fn parse_flag(value: &str, name: &str) -> Result<bool, NotificationQueryRefused> {
    match value {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(NotificationQueryRefused::new(format!(
            "{name} must be true or false"
        ))),
    }
}

fn parse_strict_number(
    value: &str,
    name: &str,
    allowed: RangeInclusive<i64>,
) -> Result<i64, NotificationQueryRefused> {
    let err = || {
        NotificationQueryRefused::new(format!(
            "{name} must be a whole number from {} to {}",
            allowed.start(),
            allowed.end()
        ))
    };
    if value.is_empty() || value.starts_with('0') || !value.bytes().all(|b| b.is_ascii_digit()) {
        return Err(err());
    }
    let parsed = value.parse::<i64>().map_err(|_| err())?;
    if !allowed.contains(&parsed) {
        return Err(err());
    }
    Ok(parsed)
}

/// Validated `POST /api/notifications/read` body (`ids` or `all: true`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotificationMark {
    Ids(Vec<i64>),
    All,
}

impl NotificationMark {
    pub const MAX_IDS: usize = 100;

    pub fn parse(data: &[u8]) -> Result<Self, NotificationQueryRefused> {
        let parsed: Value = serde_json::from_slice(data)
            .map_err(|_| NotificationQueryRefused::new("send exactly one of ids or all"))?;
        let Some(body) = parsed.as_object() else {
            return Err(NotificationQueryRefused::new("send exactly one of ids or all"));
        };
        let keys_valid = body.len() == 1 && body.keys().all(|k| k == "ids" || k == "all");
        if !keys_valid {
            return Err(NotificationQueryRefused::new("send exactly one of ids or all"));
        }
        if let Some(all_val) = body.get("all") {
            return parse_all_mark(all_val);
        }
        parse_ids_mark(body.get("ids"))
    }
}

fn parse_all_mark(val: &Value) -> Result<NotificationMark, NotificationQueryRefused> {
    if val.as_bool() != Some(true) {
        return Err(NotificationQueryRefused::new("all must be true"));
    }
    Ok(NotificationMark::All)
}

fn parse_ids_mark(val: Option<&Value>) -> Result<NotificationMark, NotificationQueryRefused> {
    let err = || {
        NotificationQueryRefused::new(format!(
            "ids must be 1 to {} whole numbers above zero",
            NotificationMark::MAX_IDS
        ))
    };
    let Some(list) = val.and_then(|v| v.as_array()) else {
        return Err(err());
    };
    if !(1..=NotificationMark::MAX_IDS).contains(&list.len()) {
        return Err(err());
    }
    let mut ids = Vec::with_capacity(list.len());
    for item in list {
        let Some(id) = item.as_i64() else {
            return Err(err());
        };
        if id < 1 {
            return Err(err());
        }
        ids.push(id);
    }
    Ok(NotificationMark::Ids(ids))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_full_query() {
        let empty: [(&str, &str); 0] = [];
        assert_eq!(NotificationQuery::read(&empty).unwrap(), NotificationQuery::default());
        let q = NotificationQuery::read(&[
            ("page", "3"),
            ("page_size", "100"),
            ("unread", "true"),
        ])
        .unwrap();
        assert_eq!((q.page, q.page_size, q.unread_only), (3, 100, true));
    }

    #[test]
    fn bad_queries_are_refused() {
        let bad: [&[(&str, &str)]; 7] = [
            &[("page", "0")],
            &[("page_size", "101")],
            &[("page_size", "05")],
            &[("unread", "yes")],
            &[("x", "1")],
            &[("page", "1"), ("page", "2")],
            &[("page", "")],
        ];
        for pairs in bad {
            assert!(NotificationQuery::read(pairs).is_err(), "{pairs:?}");
        }
    }

    #[test]
    fn mark_bodies_validated() {
        assert_eq!(NotificationMark::parse(br#"{"all":true}"#).unwrap(), NotificationMark::All);
        assert_eq!(
            NotificationMark::parse(br#"{"ids":[1,2]}"#).unwrap(),
            NotificationMark::Ids(vec![1, 2])
        );
        let too_many = format!(
            "{{\"ids\":[{}]}}",
            (1..=101).map(|i| i.to_string()).collect::<Vec<_>>().join(",")
        );
        for bad in [
            "{}",
            r#"{"all":false}"#,
            r#"{"all":true,"ids":[1]}"#,
            r#"{"ids":[]}"#,
            r#"{"ids":[0]}"#,
            r#"{"ids":["a"]}"#,
            r#"{"ids":[1],"x":1}"#,
            "nope",
            too_many.as_str(),
        ] {
            assert!(NotificationMark::parse(bad.as_bytes()).is_err(), "{bad}");
        }
    }
}
