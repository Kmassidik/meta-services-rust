//! Sanitizer for untrusted log/error text arriving from helpers or workloads.

use std::str::Chars;

const ESCAPE_CHAR: char = '\x1b';
const BELL_CHAR: char = '\x07';
const NEWLINE_CHAR: char = '\n';
const TAB_CHAR: char = '\t';
const SPACE_CHAR: char = ' ';
const CSI_FINAL_MIN: u32 = 0x40;
const CSI_FINAL_MAX: u32 = 0x7E;

/// Strips ANSI escape sequences and control characters, keeps the last `lines` non-empty lines,
/// and trims the front to at most `max_bytes` UTF-8 bytes without splitting a character.
pub struct UntrustedText;

impl UntrustedText {
    pub fn tail_bytes(raw: &[u8], lines: usize, max_bytes: usize) -> String {
        Self::tail(&String::from_utf8_lossy(raw), lines, max_bytes)
    }

    pub fn tail(raw: &str, lines: usize, max_bytes: usize) -> String {
        let cleaned = clean(raw);
        let non_empty: Vec<&str> = cleaned.split(NEWLINE_CHAR).filter(|s| !s.is_empty()).collect();
        let start = non_empty.len().saturating_sub(lines);
        let joined = non_empty[start..].join("\n");
        cut_start(&joined, max_bytes)
    }
}

fn clean(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw.chars();
    while let Some(ch) = rest.next() {
        if ch == ESCAPE_CHAR {
            skip_escape_sequence(&mut rest);
            continue;
        }
        if let Some(kept) = plain_char(ch) {
            out.push(kept);
        }
    }
    out
}

fn plain_char(ch: char) -> Option<char> {
    if ch == NEWLINE_CHAR {
        return Some(NEWLINE_CHAR);
    }
    if ch == TAB_CHAR {
        return Some(SPACE_CHAR);
    }
    if ch.is_control() {
        return None;
    }
    Some(ch)
}

fn skip_escape_sequence(rest: &mut Chars<'_>) {
    let Some(kind) = rest.next() else {
        return;
    };
    match kind {
        '[' => skip_control_sequence(rest),
        ']' => skip_string_sequence(rest),
        _ => {}
    }
}

fn skip_control_sequence(rest: &mut Chars<'_>) {
    for ch in rest.by_ref() {
        let code = ch as u32;
        if (CSI_FINAL_MIN..=CSI_FINAL_MAX).contains(&code) {
            return;
        }
    }
}

fn skip_string_sequence(rest: &mut Chars<'_>) {
    while let Some(ch) = rest.next() {
        if ch == BELL_CHAR {
            return;
        }
        if ch == ESCAPE_CHAR {
            let _ = rest.next();
            return;
        }
    }
}

fn cut_start(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let mut size = text.len();
    let mut byte_offset = 0;
    for ch in text.chars() {
        if size <= max_bytes {
            break;
        }
        let len = ch.len_utf8();
        size -= len;
        byte_offset += len;
    }
    text[byte_offset..].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_ansi_and_caps_bytes_and_lines() {
        let hostile = format!(
            "\x1b[31m<b>red</b>\x1b]0;title\x07\x00\n{}\n{}",
            (1..=20).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n"),
            "é".repeat(2000)
        );
        let out = UntrustedText::tail(&hostile, 12, 2048);
        assert!(out.len() <= 2048);
        assert!(!out.contains('\x1b'));
        assert!(!out.contains('\x00'));
        assert!(!out.contains('\x07'));
        assert!(out.split('\n').count() <= 12);
    }

    #[test]
    fn tabs_become_spaces_and_esc_backslash_terminates_osc() {
        let out = UntrustedText::tail("a\tb\x1b]0;hidden\x1b\\c", 5, 100);
        assert_eq!(out, "a bc");
    }
}
