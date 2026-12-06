//! Machine display names (Unicode NFC collision key), local host names, CPU model text, and helper failure text.

use crate::strict::{Ids, InputError, StrictObject};
use crate::untrusted_text::UntrustedText;
use std::collections::HashMap;
use unicode_normalization::char::is_combining_mark;
use unicode_normalization::UnicodeNormalization;

const LOCAL_NAME_MAX_LEN: usize = 63;

/// Human-readable display name rules for machines in the panel.
pub struct MachineDisplayName;

impl MachineDisplayName {
    pub const MAX_LENGTH: usize = 48;
    pub const ALLOWED_PUNCTUATION: [char; 7] = ['-', '_', '.', '(', ')', '\'', '&'];
    pub const RULE: &'static str =
        "Use letters, numbers, spaces and - _ . ( ) ' &, up to 48 characters.";
    pub const TAKEN: &'static str = "another machine already has that name";

    pub fn problem(name: &str) -> Option<&'static str> {
        if name.is_empty() {
            return Some("Give the machine a name.");
        }
        let normalized: String = name.nfc().collect();
        if normalized.chars().count() > Self::MAX_LENGTH {
            return Some(Self::RULE);
        }
        let all_allowed = normalized.chars().all(is_allowed_display_char);
        let has_alnum = normalized.chars().any(|c| c.is_alphabetic() || c.is_ascii_digit());
        if !all_allowed || !has_alnum {
            return Some(Self::RULE);
        }
        if name != name.trim_matches(char::is_whitespace) || name.contains("  ") {
            return Some(Self::RULE);
        }
        None
    }

    pub fn checked(name: &str) -> Result<String, InputError> {
        if let Some(reason) = Self::problem(name) {
            return Err(InputError::new(reason));
        }
        Ok(name.to_string())
    }

    /// Case-insensitive Unicode NFC comparison key so `"Café"` (NFC) and `"Cafe\u{301}"` (NFD) collide.
    pub fn comparable(name: &str) -> String {
        name.nfc().collect::<String>().to_lowercase()
    }
}

fn is_allowed_display_char(ch: char) -> bool {
    ch.is_alphabetic()
        || is_combining_mark(ch)
        || ch.is_ascii_digit()
        || ch == ' '
        || MachineDisplayName::ALLOWED_PUNCTUATION.contains(&ch)
}

/// Cleans the optional `cpu_model` and hardware spec names reported by helpers.
pub struct CpuModelText;

impl CpuModelText {
    pub const MAX_LENGTH: usize = 120;
    pub const MAX_INCOMING: usize = 4096;

    pub(crate) fn optional(object: &StrictObject, key: &str) -> Result<Option<String>, InputError> {
        let Some(raw) = object.optional_string(key, Self::MAX_INCOMING)? else {
            return Ok(None);
        };
        Ok(Self::clean(&raw))
    }

    pub fn clean(raw: &str) -> Option<String> {
        let mapped: String = raw
            .chars()
            .map(|c| if c.is_whitespace() { ' ' } else { c })
            .filter(|&c| is_printable_cpu_char(c))
            .collect();
        let joined = mapped
            .split(' ')
            .filter(|w| !w.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let cut: String = joined.chars().take(Self::MAX_LENGTH).collect();
        let trimmed = cut.trim();
        if trimmed.is_empty() {
            return None;
        }
        Some(trimmed.to_string())
    }
}

fn is_printable_cpu_char(ch: char) -> bool {
    if ch.is_control() {
        return false;
    }
    let code = ch as u32;
    let is_format_or_pua = matches!(
        code,
        0x00AD
            | 0x061C
            | 0x180E
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x206F
            | 0xFEFF
            | 0xFFF9..=0xFFFB
            | 0xE000..=0xF8FF
            | 0xE0001
            | 0xE0020..=0xE007F
            | 0xF0000..=0xFFFFD
            | 0x100000..=0x10FFFD
    );
    !is_format_or_pua
}

/// Sanitizes the `error` field of a finished helper order.
pub struct HelperFailureText;

impl HelperFailureText {
    pub const MAX_LINES: usize = 40;
    pub const MAX_BYTES: usize = 6000;
    const ERROR_KEY: &'static str = "error";

    pub fn clean(text: &str) -> String {
        UntrustedText::tail(text, Self::MAX_LINES, Self::MAX_BYTES)
    }

    pub fn clean_result(result: &HashMap<String, String>) -> HashMap<String, String> {
        let mut cleaned = result.clone();
        if let Some(err) = cleaned.get(Self::ERROR_KEY).cloned() {
            cleaned.insert(Self::ERROR_KEY.to_string(), Self::clean(&err));
        }
        cleaned
    }
}

/// Derives a safe machine ID from a local host name.
pub struct LocalMachineName;

impl LocalMachineName {
    pub const FALLBACK: &'static str = "this-machine";

    pub fn make(host_name: &str) -> String {
        let first_label = host_name.split('.').next().unwrap_or("");
        let cleaned: String = first_label
            .to_lowercase()
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        let without_leading: String = cleaned
            .trim_start_matches('-')
            .chars()
            .take(LOCAL_NAME_MAX_LEN)
            .collect();
        let candidate = without_leading.trim_end_matches('-');
        if Ids::is_valid(candidate) {
            candidate.to_string()
        } else {
            Self::FALLBACK.to_string()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legal_and_refused_display_names() {
        let max_x = "x".repeat(48);
        let legal = [
            "Mac Studio",
            "Luca's PC (RTX)",
            "mac-mini",
            "R&D box_2.0",
            "Ünïcode Café",
            "1",
            "a",
            max_x.as_str(),
        ];
        for name in legal {
            assert_eq!(MachineDisplayName::problem(name), None, "{name}");
        }

        let over_x = "x".repeat(49);
        let refused = [
            "",
            " ",
            " lead",
            "trail ",
            "two  spaces",
            "a\tb",
            "line\nbreak",
            "nul\0byte",
            "<b>x</b>",
            "a\"b",
            "a`b",
            "a$b",
            "a;b",
            "a/b",
            "a\\b",
            "a{b}",
            "a|b",
            "a b\"c';rm -rf ~;",
            "...",
            "- - -",
            "😀",
            "Mac 😀",
            over_x.as_str(),
            "a:b",
            "a=b",
            "a%b",
        ];
        for name in refused {
            assert!(MachineDisplayName::problem(name).is_some(), "{name:?}");
        }
        assert_eq!(
            MachineDisplayName::problem("a;b"),
            Some("Use letters, numbers, spaces and - _ . ( ) ' &, up to 48 characters.")
        );
        assert_eq!(MachineDisplayName::problem(""), Some("Give the machine a name."));
    }

    #[test]
    fn display_name_comparable_uses_nfc_and_lowercase() {
        assert_eq!(
            MachineDisplayName::comparable("Mac Studio"),
            MachineDisplayName::comparable("mac STUDIO")
        );
        assert_eq!(
            MachineDisplayName::comparable("Caf\u{e9}"),
            MachineDisplayName::comparable("Cafe\u{301}")
        );
        assert_ne!(
            MachineDisplayName::comparable("Mac Studio"),
            MachineDisplayName::comparable("Mac-Studio")
        );
    }

    #[test]
    fn helper_failure_text_cleans_only_error_entry() {
        let short = "The VM did not start.\nTry 1, with systemd: it stopped right after it started (exit code 255).";
        assert_eq!(HelperFailureText::clean(short), short);

        let hostile = format!("\x1b[31mbad\x1b[0m\x00\n{}", "x".repeat(20_000));
        let cleaned = HelperFailureText::clean(&hostile);
        assert!(cleaned.len() <= HelperFailureText::MAX_BYTES);
        assert!(!cleaned.contains('\x1b') && !cleaned.contains('\x00'));

        let map = HashMap::from([
            ("error".into(), "a\x07b".into()),
            ("workload_id".into(), "w-1".into()),
            ("port".into(), "9200".into()),
        ]);
        let res = HelperFailureText::clean_result(&map);
        assert_eq!(res.get("error").map(String::as_str), Some("ab"));
        assert_eq!(res.get("workload_id").map(String::as_str), Some("w-1"));

        let no_err = HashMap::from([("workload_id".into(), "w-1".into())]);
        assert_eq!(HelperFailureText::clean_result(&no_err), no_err);
    }

    #[test]
    fn local_machine_name_normalizes_and_falls_back() {
        assert_eq!(LocalMachineName::make("MacBook-Pro-mac.local"), "macbook-pro-mac");
        assert_eq!(LocalMachineName::make("Kurnia's MacBook Pro"), "kurnia-s-macbook-pro");
        assert_eq!(LocalMachineName::make("mac-studio"), "mac-studio");
        assert_eq!(LocalMachineName::make("dgx.spark.lan"), "dgx");
        for odd in ["", ".", "---", "...", "日本語", "-", " "] {
            assert_eq!(LocalMachineName::make(odd), LocalMachineName::FALLBACK, "{odd}");
        }
        let long = LocalMachineName::make(&"a".repeat(200));
        assert!(long.len() <= 63 && Ids::is_valid(&long));
        assert!(Ids::is_valid(&LocalMachineName::make("-Weird_Name--")));
    }
}
