//! Unit tests for `strict_object`, `untrusted_text`, and `command_runner`
//! (ports `SharedRulesTests.swift`, `UntrustedTextTests.swift`, plus full edge cases).

use crate::command_runner::{CommandFailure, CommandRunner, CommandSpec};
use crate::strict_object::{InputError, StrictObject};
use crate::untrusted_text::{sanitize_chars, tail, tail_bytes, UntrustedText};
use regex::Regex;
use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;
use tempfile::TempDir;

#[test]
fn strict_object_rejects_non_objects_and_sorts_unknown_keys() {
    for raw in [&b""[..], b"[]", b"123", b"\"str\"", b"null", b"{bad"] {
        assert_eq!(
            StrictObject::from_slice(raw, &["a"]).unwrap_err(),
            InputError("body must be a JSON object".into())
        );
    }
    let err = StrictObject::from_slice(br#"{"zeta":1,"alpha":2,"ok":3}"#, &["ok"]).unwrap_err();
    assert_eq!(err, InputError("unknown field alpha".into()));
}

#[test]
fn strict_object_tells_bool_from_number_and_checks_int_bounds() {
    let obj = StrictObject::from_slice(
        br#"{"flag":true,"count":1,"frac":1.5,"huge":9000000000000000,"neg":-5,"whole_float":4.0}"#,
        &["flag", "count", "frac", "huge", "neg", "whole_float"],
    )
    .expect("parse");

    assert!(obj.bool("flag").expect("bool"));
    assert_eq!(
        obj.bool("count").unwrap_err(),
        InputError("count must be true or false".into())
    );
    assert_eq!(
        obj.int("flag", 0..=5).unwrap_err(),
        InputError("flag must be a whole number".into())
    );
    assert_eq!(obj.int("count", 0..=5).expect("int"), 1);
    assert_eq!(obj.int("whole_float", 0..=5).expect("4.0 is whole"), 4);
    assert_eq!(obj.int("neg", -10..=0).expect("neg"), -5);
    assert_eq!(
        obj.int("count", 2..=5).unwrap_err(),
        InputError("count is out of range".into())
    );
    assert_eq!(
        obj.int("frac", 0..=5).unwrap_err(),
        InputError("frac must be a whole number".into())
    );
    assert_eq!(
        obj.int("huge", 0..=i64::MAX).unwrap_err(),
        InputError("huge must be a whole number".into())
    );
}

#[test]
fn strict_object_tells_explicit_null_from_missing_key() {
    let obj = StrictObject::from_slice(
        br#"{"cleared":null,"set":3}"#,
        &["cleared", "set", "absent"],
    )
    .expect("parse");
    assert!(obj.is_null("cleared"));
    assert!(!obj.is_null("set"));
    assert!(!obj.is_null("absent"));
    assert!(!obj.has("cleared"));
    assert!(obj.has("set"));
    assert!(!obj.has("absent"));
    let expected: BTreeSet<String> = ["cleared".to_string(), "set".to_string()].into_iter().collect();
    assert_eq!(obj.keys(), expected);
    assert_eq!(obj.optional_string("cleared", 10).expect("null opt"), None);
    assert_eq!(obj.optional_string("absent", 10).expect("absent opt"), None);
}

#[test]
fn strict_object_strings_unicode_char_counts_choices_double_and_nested_paths() {
    let body = r#"{
        "id": "mac-mini-1",
        "bad_id": "UPPER",
        "emoji": "🦀🦀🦀",
        "gb": 12.5,
        "mode": "container",
        "nested": {"extra_z": 1, "extra_a": 2},
        "tags": ["ab", "cd"],
        "bad_tags": ["ab", "NOPE"],
        "items": [{"name": "ok"}, {"nope": 1}]
    }"#
    .as_bytes();
    let allowed = [
        "id", "bad_id", "emoji", "gb", "mode", "nested", "tags", "bad_tags", "items",
    ];
    let obj = StrictObject::from_slice(body, &allowed).expect("parse");

    assert_eq!(obj.id("id").expect("id"), "mac-mini-1");
    assert_eq!(
        obj.id("bad_id").unwrap_err(),
        InputError("bad_id is not a valid id".into())
    );

    // 3 crab emojis = 12 UTF-8 bytes, 3 Unicode scalar chars!
    assert_eq!(obj.string("emoji", None, 3, 3).expect("3 chars"), "🦀🦀🦀");
    assert_eq!(
        obj.string("emoji", None, 2, 1).unwrap_err(),
        InputError("emoji has a bad length".into())
    );

    assert!((obj.double("gb", 0.0..=100.0).expect("double") - 12.5).abs() < 1e-9);
    assert_eq!(
        obj.double("gb", 0.0..=10.0).unwrap_err(),
        InputError("gb is out of range".into())
    );
    assert_eq!(
        obj.double("mode", 0.0..=10.0).unwrap_err(),
        InputError("mode must be a number".into())
    );

    assert_eq!(
        obj.choice("mode", &["none", "container"]).expect("choice"),
        "container"
    );
    assert_eq!(
        obj.choice("mode", &["none"]).unwrap_err(),
        InputError("mode is not an allowed value".into())
    );

    assert_eq!(
        obj.object("nested", &[]).unwrap_err(),
        InputError("unknown field nested/extra_a".into())
    );

    let lower_re = Regex::new("^[a-z]{2}$").expect("re");
    assert_eq!(
        obj.strings("tags", 5, &lower_re, 4).expect("tags"),
        vec!["ab".to_string(), "cd".to_string()]
    );
    assert_eq!(
        obj.strings("tags", 1, &lower_re, 4).unwrap_err(),
        InputError("tags has too many items".into())
    );
    assert_eq!(
        obj.strings("bad_tags", 5, &lower_re, 4).unwrap_err(),
        InputError("bad_tags/1 has a bad shape".into())
    );
    assert_eq!(
        obj.objects("items", &["name"], 5).unwrap_err(),
        InputError("unknown field items/1/nope".into())
    );
}

#[test]
fn untrusted_text_removes_ansi_csi_osc_and_single_char_escapes() {
    assert_eq!(
        UntrustedText::tail("\u{1B}[31mred\u{1B}[0m ok\u{1B}[2J", 12, 2048),
        "red ok"
    );
    assert_eq!(
        UntrustedText::tail("a\u{1B}]0;title\u{07}b\u{1B}]8;;http://x\u{1B}\\c", 12, 2048),
        "abc"
    );
    assert_eq!(UntrustedText::tail("a\u{1B}Mb", 12, 2048), "ab");
    assert_eq!(UntrustedText::tail("trailing\u{1B}", 12, 2048), "trailing");
    assert_eq!(
        UntrustedText::tail("unclosed\u{1B}[31;1", 12, 2048),
        "unclosed"
    );
}

#[test]
fn untrusted_text_control_chars_lines_utf8_cap_lossy_and_markup() {
    assert_eq!(
        tail("one\r\ntwo\u{00}\u{07}\u{7F}\u{85}\nthree\tx", 12, 2048),
        "one\ntwo\nthree x"
    );

    let mut thirty = String::new();
    for i in 1..=30 {
        thirty.push_str(&format!("line {i}\n"));
    }
    let kept = tail(&thirty, 12, 2048);
    assert_eq!(kept.split('\n').count(), 12);
    assert!(kept.starts_with("line 19"));
    assert!(kept.ends_with("line 30"));

    // Multi-byte UTF-8 boundary check ('é' is 2 bytes; 2048 bytes = 1024 'é's; 2047 bytes = 1023 'é's).
    let accents = "é".repeat(3000);
    let capped_even = tail(&accents, 12, 2048);
    assert_eq!(capped_even.len(), 2048);
    assert!(capped_even.chars().all(|c| c == 'é'));

    let capped_odd = tail(&accents, 12, 2047);
    assert_eq!(capped_odd.len(), 2046);
    assert!(capped_odd.chars().all(|c| c == 'é'));

    assert_eq!(tail("", 12, 2048), "");
    assert_eq!(
        tail_bytes(&[0x68, 0x69, 0xFF, 0xFE, 0x0A], 12, 2048),
        "hi\u{FFFD}\u{FFFD}"
    );
    assert_eq!(
        tail("<img src=x onerror=alert(1)>", 12, 2048),
        "<img src=x onerror=alert(1)>"
    );
    assert_eq!(sanitize_chars("\u{1B}[32mhello\tworld", 7), "hello w");
}

#[tokio::test]
async fn command_runner_async_and_sync_success_stdin_and_env() {
    let cat = Path::new("/bin/cat");
    let mut spec = CommandSpec::new(cat, &[], Duration::from_secs(5));
    spec.stdin = Some(b"piped stdin payload");
    let out_async = CommandRunner::run_async(&spec).await.expect("async cat");
    assert_eq!(out_async, b"piped stdin payload");

    let out_sync = CommandRunner::run_sync(&spec).expect("sync cat");
    assert_eq!(out_sync, b"piped stdin payload");

    let usr_bin_env = Path::new("/usr/bin/env");
    let mut env_spec = CommandSpec::new(usr_bin_env, &[], Duration::from_secs(5));
    env_spec.clear_env = true;
    env_spec.env = &[("CUSTOM_VAR", "isolated")];
    let env_out = CommandRunner::run_async(&env_spec).await.expect("env async");
    assert_eq!(env_out, b"CUSTOM_VAR=isolated\n");
    let env_out_sync = CommandRunner::run_sync(&env_spec).expect("env sync");
    assert_eq!(env_out_sync, b"CUSTOM_VAR=isolated\n");
}

#[tokio::test]
async fn command_runner_missing_non_executable_failed_stderr_tail_timeout_and_stdout_cap() {
    let missing_spec = CommandSpec::new(
        Path::new("/nonexistent/ms-core-binary"),
        &[],
        Duration::from_secs(1),
    );
    assert_eq!(
        CommandRunner::run_async(&missing_spec).await.unwrap_err(),
        CommandFailure::Missing
    );
    assert_eq!(
        CommandRunner::run_sync(&missing_spec).unwrap_err(),
        CommandFailure::Missing
    );

    // Non-executable file returns Missing.
    let dir = TempDir::new().expect("tempdir");
    let non_exec = dir.path().join("script.sh");
    fs::write(&non_exec, b"#!/bin/sh\necho hi\n").expect("write");
    fs::set_permissions(&non_exec, fs::Permissions::from_mode(0o600)).expect("chmod 600");
    let non_exec_spec = CommandSpec::new(&non_exec, &[], Duration::from_secs(1));
    assert_eq!(
        CommandRunner::run_async(&non_exec_spec).await.unwrap_err(),
        CommandFailure::Missing
    );

    // Non-zero exit captures rolling 4 KiB stderr tail.
    let sh = Path::new("/bin/sh");
    let mut fail_spec = CommandSpec::new(
        sh,
        &["-c", "printf '0123456789ABCDEF' >&2; exit 42"],
        Duration::from_secs(5),
    );
    fail_spec.max_stderr_tail_bytes = 6;
    assert_eq!(
        CommandRunner::run_async(&fail_spec).await.unwrap_err(),
        CommandFailure::Failed(42, "ABCDEF".to_string())
    );
    assert_eq!(
        CommandRunner::run_sync(&fail_spec).unwrap_err(),
        CommandFailure::Failed(42, "ABCDEF".to_string())
    );

    // Timeout kills process and sets timed_out = true / CommandFailure::TimedOut.
    let slow_spec = CommandSpec::new(sh, &["-c", "sleep 10"], Duration::from_millis(80));
    let exec_out = CommandRunner::exec_async(&slow_spec)
        .await
        .expect("exec_async returns timed_out struct");
    assert!(exec_out.timed_out);
    assert_eq!(
        CommandRunner::run_async(&slow_spec).await.unwrap_err(),
        CommandFailure::TimedOut
    );
    assert_eq!(
        CommandRunner::run_sync(&slow_spec).unwrap_err(),
        CommandFailure::TimedOut
    );

    // Stdout exceeding cap returns TooMuchOutput immediately.
    let mut loud_spec = CommandSpec::new(
        sh,
        &["-c", "yes metaservice-output-flood"],
        Duration::from_secs(5),
    );
    loud_spec.max_stdout_bytes = 256;
    assert_eq!(
        CommandRunner::run_async(&loud_spec).await.unwrap_err(),
        CommandFailure::TooMuchOutput
    );
    assert_eq!(
        CommandRunner::run_sync(&loud_spec).unwrap_err(),
        CommandFailure::TooMuchOutput
    );
}
