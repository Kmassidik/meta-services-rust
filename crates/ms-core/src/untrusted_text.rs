//! Sanitizer and byte/line tailing for untrusted VM or helper log output (`MSCore/UntrustedText.swift`).
//!
//! Strips ANSI CSI (`ESC [` ... `0x40..=0x7E`), OSC (`ESC ]` ... `BEL` or `ESC \`), and single-char
//! `ESC <x>` sequences; turns `\t` into `' '`, preserves `\n`, removes all Unicode `Cc` control
//! characters (`0x00..=0x1F` and `0x7F..=0x9F`), keeps the last `lines` non-empty lines, and trims
//! from the start to at most `max_bytes` UTF-8 bytes without splitting any Unicode scalar.

/// ESC scalar (`\x1b`).
const ESCAPE: char = '\u{1B}';

/// BEL scalar (`\x07`).
const BELL: char = '\u{07}';

/// Newline scalar (`\n`).
const NEWLINE: char = '\n';

/// Tab scalar (`\t`).
const TAB: char = '\t';

/// Replacement for tab (`' '`).
const SPACE: char = ' ';

/// CSI final byte range (`0x40..=0x7E`, i.e. `'@'..='~'`).
const CSI_FINAL_MIN: u32 = 0x40;
const CSI_FINAL_MAX: u32 = 0x7E;

/// C0 control range upper bound (`0x1F`).
const C0_CONTROL_MAX: u32 = 0x1F;

/// DEL + C1 control range (`0x7F..=0x9F`).
const C1_CONTROL_MIN: u32 = 0x7F;
const C1_CONTROL_MAX: u32 = 0x9F;

/// Cleans raw bytes (decoded as lossy UTF-8, replacing invalid sequences with `U+FFFD`),
/// keeps at most the last `lines` non-empty lines, and trims the start to `max_bytes` UTF-8 bytes.
pub fn tail_bytes(raw: &[u8], lines: usize, max_bytes: usize) -> String {
    let decoded = String::from_utf8_lossy(raw);
    tail(&decoded, lines, max_bytes)
}

/// Cleans `raw` text, keeps at most the last `lines` non-empty lines (`split('\n')` omitting empty
/// subsequences, matching Swift `String.split(separator: "\n").suffix(lines)`), and cuts the start
/// so the returned string is at most `max_bytes` UTF-8 bytes on a character boundary.
pub fn tail(raw: &str, lines: usize, max_bytes: usize) -> String {
    if lines == 0 || max_bytes == 0 {
        return String::new();
    }
    let cleaned = clean(raw);
    let non_empty: Vec<&str> = cleaned.split(NEWLINE).filter(|s| !s.is_empty()).collect();
    let start_idx = non_empty.len().saturating_sub(lines);
    let joined = non_empty[start_idx..].join("\n");
    cut_start(&joined, max_bytes)
}

/// Cleans `raw` by stripping terminal escape sequences and control characters (preserving `\n`,
/// converting `\t` to `' '`), without line-splitting or byte truncation.
pub fn clean(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw.chars();
    while let Some(scalar) = rest.next() {
        if scalar == ESCAPE {
            skip_escape_sequence(&mut rest);
            continue;
        }
        if let Some(kept) = plain(scalar) {
            out.push(kept);
        }
    }
    out
}

/// Cleans `raw` and truncates from the end to at most `max_chars` Unicode characters.
pub fn sanitize_chars(raw: &str, max_chars: usize) -> String {
    clean(raw).chars().take(max_chars).collect()
}

fn plain(scalar: char) -> Option<char> {
    if scalar == NEWLINE {
        return Some(NEWLINE);
    }
    if scalar == TAB {
        return Some(SPACE);
    }
    if is_unicode_control(scalar) {
        return None;
    }
    Some(scalar)
}

/// Exact match for Unicode General Category `Cc` (`scalar.properties.generalCategory == .control` in Swift):
/// `U+0000..=U+001F` and `U+007F..=U+009F`.
fn is_unicode_control(scalar: char) -> bool {
    let code = scalar as u32;
    code <= C0_CONTROL_MAX || (C1_CONTROL_MIN..=C1_CONTROL_MAX).contains(&code)
}

fn skip_escape_sequence(rest: &mut std::str::Chars<'_>) {
    let Some(kind) = rest.next() else {
        return;
    };
    if kind == '[' {
        skip_control_sequence(rest);
        return;
    }
    if kind == ']' {
        skip_string_sequence(rest);
    }
}

fn skip_control_sequence(rest: &mut std::str::Chars<'_>) {
    for scalar in rest.by_ref() {
        let code = scalar as u32;
        if (CSI_FINAL_MIN..=CSI_FINAL_MAX).contains(&code) {
            return;
        }
    }
}

fn skip_string_sequence(rest: &mut std::str::Chars<'_>) {
    while let Some(scalar) = rest.next() {
        if scalar == BELL {
            return;
        }
        if scalar == ESCAPE {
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
        let ch_len = ch.len_utf8();
        size -= ch_len;
        byte_offset += ch_len;
    }
    text[byte_offset..].to_string()
}

/// Namespace struct mirroring Swift `UntrustedText` enum.
pub struct UntrustedText;

impl UntrustedText {
    /// Cleans `raw` text, keeps the last `lines` non-empty lines, and trims from the start to `max_bytes`.
    pub fn tail(raw: &str, lines: usize, max_bytes: usize) -> String {
        tail(raw, lines, max_bytes)
    }

    /// Lossily decodes `raw` UTF-8 bytes and applies `UntrustedText::tail`.
    pub fn tail_bytes(raw: &[u8], lines: usize, max_bytes: usize) -> String {
        tail_bytes(raw, lines, max_bytes)
    }

    /// Strips escape sequences and control characters while keeping `\n` and converting `\t` to `' '`.
    pub fn clean(raw: &str) -> String {
        clean(raw)
    }
}
