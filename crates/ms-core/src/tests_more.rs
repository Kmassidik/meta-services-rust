//! Additional tests for `StrictObject::from_value`, `InputError`, `CommandRunner::exec_sync`,
//! `RollingTail` large chunks, and multi-byte UTF-8 strict/untrusted rules.

use crate::clock::{Clock, FixedClock};
use crate::command_runner::{CommandRunner, CommandSpec};
use crate::ids::random_alphanum;
use crate::secret_box::SecretBox;
use crate::strict_object::{InputError, StrictObject};
use crate::tokens::fill_random_bytes;
use crate::untrusted_text::tail;
use serde_json::json;
use std::path::Path;
use std::time::Duration;

#[test]
fn strict_object_from_value_and_input_error_traits() {
    let val = json!({"name": "alpha", "count": 42});
    let obj = StrictObject::from_value(val, &["name", "count"]).expect("from_value");
    assert_eq!(obj.string("name", None, 32, 1).expect("name"), "alpha");
    assert_eq!(obj.int("count", 0..=100).expect("count"), 42);

    let bad = StrictObject::from_value(json!([1, 2, 3]), &["a"]).unwrap_err();
    assert_eq!(bad.message(), "body must be a JSON object");
    assert_eq!(format!("{bad}"), "body must be a JSON object");
    let as_err: &dyn std::error::Error = &bad;
    assert_eq!(as_err.to_string(), "body must be a JSON object");
}

#[test]
fn strict_object_nested_objects_and_optional_string_present() {
    let raw = br#"{
        "note": "hello",
        "bad_note": 99,
        "children": [
            {"id": "vm-1", "enabled": true},
            {"id": "vm-2", "enabled": false}
        ]
    }"#;
    let obj = StrictObject::from_slice(raw, &["note", "bad_note", "children"]).expect("parse");
    assert_eq!(
        obj.optional_string("note", 16).expect("opt string"),
        Some("hello".to_string())
    );
    assert_eq!(
        obj.optional_string("bad_note", 16).unwrap_err(),
        InputError("bad_note must be a string".into())
    );
    let children = obj
        .objects("children", &["id", "enabled"], 4)
        .expect("children");
    assert_eq!(children.len(), 2);
    assert_eq!(children[0].id("id").expect("id0"), "vm-1");
    assert!(children[0].bool("enabled").expect("en0"));
    assert_eq!(children[1].id("id").expect("id1"), "vm-2");
    assert!(!children[1].bool("enabled").expect("en1"));
}

#[test]
fn strict_object_u64_above_i64_max_is_rejected_cleanly() {
    let raw = br#"{"u": 18446744073709551615}"#;
    let obj = StrictObject::from_slice(raw, &["u"]).expect("parse");
    assert_eq!(
        obj.int("u", 0..=i64::MAX).unwrap_err(),
        InputError("u must be a whole number".into())
    );
}

#[test]
fn random_alphanum_and_fill_random_bytes_and_fixed_clock_alias() {
    let s = random_alphanum(24);
    assert_eq!(s.len(), 24);
    assert!(s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()));

    let mut buf = [0u8; 64];
    fill_random_bytes(&mut buf);
    assert!(buf.iter().any(|&b| b != 0));

    let fc = FixedClock::new(1234.5);
    assert_eq!(fc.now_secs(), 1234);
}

#[test]
fn secret_box_debug_does_not_leak_key_bytes() {
    let sbox = SecretBox::from_key_bytes(&[0xAB; 32]).expect("key");
    let dbg_str = format!("{sbox:?}");
    assert!(dbg_str.contains("SecretBox"));
    assert!(!dbg_str.contains("171"));
    assert!(!dbg_str.contains("ab"));
}

#[test]
fn untrusted_text_4byte_emoji_never_splits_utf8_scalar() {
    let crabs = "🦀".repeat(100);
    // Each 🦀 is 4 UTF-8 bytes; max_bytes = 10 should drop until <= 10 -> 8 bytes = 2 crabs.
    let kept = tail(&crabs, 5, 10);
    assert_eq!(kept.len(), 8);
    assert_eq!(kept, "🦀🦀");
}

#[test]
fn command_runner_exec_sync_and_large_stderr_chunk_tail() {
    let sh = Path::new("/bin/sh");
    let mut spec = CommandSpec::new(
        sh,
        &["-c", "dd if=/dev/zero bs=1024 count=16 2>/dev/null | tr '\\0' 'X' >&2; printf 'END' >&2; exit 7"],
        Duration::from_secs(5),
    );
    spec.max_stderr_tail_bytes = 8;
    let raw = CommandRunner::exec_sync(&spec).expect("exec_sync");
    assert_eq!(raw.exit_code, 7);
    assert!(!raw.timed_out);
    assert_eq!(raw.stderr_text(), "XXXXXEND");
}
