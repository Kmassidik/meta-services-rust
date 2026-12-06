//! Additional edge-case tests for concurrency, boundary conditions, and type validation.

use crate::clock::{iso8601_utc, Clock, ManualClock};
use crate::command_runner::{CommandFailure, CommandRunner, CommandSpec, DEFAULT_STDERR_TAIL_BYTES};
use crate::ids::Ids;
use crate::secret_box::{SecretBox, SecretBoxError};
use crate::strict_object::{InputError, StrictObject};
use crate::throttle::Throttle;
use crate::tokens::{Tokens, constant_time_eq};
use crate::untrusted_text::UntrustedText;
use regex::Regex;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;

#[test]
fn clock_negative_epochs_and_fractional_advances() {
    let clock = ManualClock::from_secs(100);
    clock.advance(-0.1);
    assert_eq!(clock.now_secs(), 99);
    assert_eq!(iso8601_utc(-1), "1969-12-31T23:59:59Z");
}

#[test]
fn ids_reject_trailing_dash_still_allowed_by_contract_and_max_boundaries() {
    // OpenAPI regex `^[a-z0-9][a-z0-9-]{0,62}$` allows trailing `-` (after initial alphanum),
    // rejects leading `-`, uppercase, underscores, and > 63 bytes.
    assert!(Ids::is_valid("a-"));
    assert!(!Ids::is_valid("-a"));
    assert!(Ids::is_valid("0"));
    assert!(Ids::is_valid("9-0-z"));
    assert!(!Ids::is_valid("a_b"));
}

#[test]
fn tokens_namespace_methods_roundtrip() {
    let tok = Tokens::random();
    assert_eq!(tok.len(), 43);
    let short_tok = Tokens::random_with_bytes(6);
    assert_eq!(short_tok.len(), 8);
    let raw = Tokens::base64url_decode(&tok).expect("decode random token");
    assert_eq!(raw.len(), 32);
    assert_eq!(Tokens::base64url(&raw), tok);
    assert!(Tokens::constant_time_eq(
        Tokens::sha256_hex("hello"),
        "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
    ));
}

#[test]
fn secret_box_trims_whitespace_in_key_file_and_rejects_group_or_world_bits() {
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("padded_ws.key");
    let raw_key = [7u8; 32];
    let text = format!("  {}\n\n", Tokens::base64url(&raw_key));
    fs::write(&path, text.as_bytes()).expect("write");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("chmod 600");

    let loaded = SecretBox::load_or_create(&path).expect("trimmed key loads");
    let direct = SecretBox::from_key_bytes(&raw_key).expect("direct");
    let ct = direct.seal("trimmed-ok").expect("seal");
    assert_eq!(loaded.open(&ct).expect("open"), "trimmed-ok");

    // Check 0640 (group read) and 0604 (other read) both trigger LooseKeyFile.
    for bad_mode in [0o640, 0o604, 0o620, 0o602, 0o777] {
        fs::set_permissions(&path, fs::Permissions::from_mode(bad_mode)).expect("chmod");
        assert_eq!(
            SecretBox::load_or_create(&path).unwrap_err(),
            SecretBoxError::LooseKeyFile,
            "mode {bad_mode:o} should be refused"
        );
    }
}

#[test]
fn secret_box_distinct_purposes_and_subjects_produce_distinct_signatures() {
    let sbox = SecretBox::from_key_bytes(&[42u8; 32]).expect("key");
    let sig_a = sbox.signature("sub-1", "vm-origin");
    let sig_b = sbox.signature("sub-1", "sandbox-port-token");
    let sig_c = sbox.signature("sub-2", "vm-origin");
    assert_eq!(sig_a.len(), 64);
    assert!(sig_a.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
    assert!(!constant_time_eq(&sig_a, &sig_b));
    assert!(!constant_time_eq(&sig_a, &sig_c));
    assert_eq!(sig_a, sbox.signature("sub-1", "vm-origin"));
}

#[test]
fn secret_box_rejects_wrong_nonce_length() {
    let sbox = SecretBox::from_key_bytes(&[9u8; 32]).expect("key");
    assert_eq!(
        sbox.seal_with_nonce("hi", &[0u8; 11]).unwrap_err(),
        SecretBoxError::CannotOpen
    );
}

#[test]
fn strict_object_missing_and_wrong_type_errors_match_swift_word_for_word() {
    let obj = StrictObject::from_slice(
        br#"{"num": 5, "flag": false, "str": "hello", "arr": [1], "obj": {"k": "abc"}}"#,
        &["num", "flag", "str", "arr", "obj"],
    )
    .expect("parse");

    assert_eq!(
        obj.string("missing", None, 10, 0).unwrap_err(),
        InputError("missing must be a string".into())
    );
    assert_eq!(
        obj.string("num", None, 10, 0).unwrap_err(),
        InputError("num must be a string".into())
    );
    assert_eq!(
        obj.string("str", None, 10, 6).unwrap_err(),
        InputError("str has a bad length".into())
    );
    let digits = Regex::new("^[0-9]+$").expect("re");
    assert_eq!(
        obj.string("str", Some(&digits), 10, 1).unwrap_err(),
        InputError("str has a bad shape".into())
    );
    assert_eq!(
        obj.object("num", &[]).unwrap_err(),
        InputError("num must be an object".into())
    );
    assert_eq!(
        obj.strings("num", 5, &digits, 10).unwrap_err(),
        InputError("num must be a list".into())
    );
    assert_eq!(
        obj.objects("num", &[], 5).unwrap_err(),
        InputError("num must be a list".into())
    );
    assert_eq!(
        obj.objects("arr", &[], 5).unwrap_err(),
        InputError("arr/0 must be an object".into())
    );

    let child = obj.object("obj", &["k"]).expect("child");
    assert_eq!(
        child.int("k", 0..=10).unwrap_err(),
        InputError("obj/k must be a whole number".into())
    );
}

#[test]
fn strict_object_regex_requires_full_match_even_without_anchors() {
    let obj = StrictObject::from_slice(br#"{"code":"abc123def"}"#, &["code"]).expect("parse");
    let unanchored_digits = Regex::new("[0-9]+").expect("re");
    assert_eq!(
        obj.string("code", Some(&unanchored_digits), 32, 1).unwrap_err(),
        InputError("code has a bad shape".into())
    );
    let obj_ok = StrictObject::from_slice(br#"{"code":"123"}"#, &["code"]).expect("parse");
    assert_eq!(
        obj_ok.string("code", Some(&unanchored_digits), 32, 1).expect("whole match"),
        "123"
    );
}

#[test]
fn throttle_concurrent_threads_never_exceed_limit() {
    let clock = Arc::new(ManualClock::default());
    let throttle = Arc::new(Throttle::new(clock, 100));
    let mut handles = Vec::new();
    for _ in 0..16 {
        let t = throttle.clone();
        handles.push(std::thread::spawn(move || {
            let mut granted = 0usize;
            for _ in 0..20 {
                if t.allow("shared-ip", 10, 60.0) {
                    granted += 1;
                }
            }
            granted
        }));
    }
    let total_granted: usize = handles.into_iter().map(|h| h.join().expect("join")).sum();
    assert_eq!(total_granted, 10);
    assert!(throttle.is_full("shared-ip", 10));
}

#[test]
fn throttle_zero_limit_is_always_refused() {
    let throttle = Throttle::default();
    assert!(!throttle.allow("k", 0, 60.0));
}

#[test]
fn untrusted_text_zero_caps_and_blank_lines_match_swift_split() {
    assert_eq!(UntrustedText::tail("hello", 0, 100), "");
    assert_eq!(UntrustedText::tail("hello", 10, 0), "");
    // Swift `clean(raw).split(separator: "\n")` omits empty subsequences by default.
    assert_eq!(UntrustedText::tail("a\n\nb\n\n", 12, 2048), "a\nb");
    assert_eq!(UntrustedText::tail("\n\n\r\n", 12, 2048), "");
    assert_eq!(UntrustedText::clean("a\tb\r\nc"), "a b\nc");
}

#[tokio::test]
async fn command_runner_directory_is_not_executable_and_early_stdin_close_does_not_hang() {
    let dir = TempDir::new().expect("tempdir");
    let dir_spec = CommandSpec::new(dir.path(), &[], Duration::from_secs(1));
    assert_eq!(
        CommandRunner::run_async(&dir_spec).await.unwrap_err(),
        CommandFailure::Missing
    );

    // Child exits immediately without reading large 512 KiB stdin (must not deadlock or SIGPIPE crash).
    let large_stdin = vec![b'x'; 512 * 1024];
    let mut spec = CommandSpec::new(Path::new("/usr/bin/true"), &[], Duration::from_secs(5));
    spec.stdin = Some(&large_stdin);
    assert_eq!(spec.max_stderr_tail_bytes, DEFAULT_STDERR_TAIL_BYTES);
    let out = CommandRunner::run_async(&spec).await.expect("true async");
    assert!(out.is_empty());
    let out_sync = CommandRunner::run_sync(&spec).expect("true sync");
    assert!(out_sync.is_empty());
}

#[tokio::test]
async fn command_runner_does_not_invoke_shell_on_arguments() {
    let echo = Path::new("/bin/echo");
    let dangerous = "$(reboot); `id` | rm -rf /";
    let args = [dangerous];
    let spec = CommandSpec::new(echo, &args, Duration::from_secs(5));
    let out = CommandRunner::exec_async(&spec).await.expect("echo");
    assert_eq!(out.exit_code, 0);
    assert!(!out.timed_out);
    assert_eq!(out.stdout_text().trim_end_matches('\n'), dangerous);
}
