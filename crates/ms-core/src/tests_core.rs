//! Unit tests for `clock`, `ids`, `tokens`, `secret_box`, and `throttle`
//! (ports `SharedRulesTests.swift`, `SecretBoxTests`, plus CryptoKit vectors & edge cases).

use crate::clock::{iso8601_utc, Clock, ManualClock, SystemClock, DEFAULT_MANUAL_CLOCK_EPOCH};
use crate::ids::{is_semver, is_valid_id, prefixed, prefixed_from_token, Ids};
use crate::secret_box::{SecretBox, SecretBoxError, CONTRACT_VERSION};
use crate::throttle::Throttle;
use crate::tokens::{
    base64url, base64url_decode, constant_time_eq, random_bytes, random_token,
    random_token_default, sha256_hex, DEFAULT_TOKEN_BYTES,
};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use tempfile::TempDir;

#[test]
fn contract_version_matches_openapi() {
    assert_eq!(CONTRACT_VERSION, "1.3.0");
}

#[test]
fn clock_manual_and_system_and_iso8601_utc() {
    let manual = ManualClock::default();
    assert_eq!(manual.now_secs(), DEFAULT_MANUAL_CLOCK_EPOCH as i64);
    manual.advance(1.75);
    assert!((manual.now_f64() - (DEFAULT_MANUAL_CLOCK_EPOCH + 1.75)).abs() < 1e-9);
    assert_eq!(manual.now_secs(), (DEFAULT_MANUAL_CLOCK_EPOCH as i64) + 1);
    manual.set(0.0);
    assert_eq!(manual.now_secs(), 0);

    let sys = SystemClock::new();
    assert!(sys.now_secs() > 1_700_000_000);
    assert!(sys.now_f64() > 1_700_000_000.0);

    assert_eq!(iso8601_utc(0), "1970-01-01T00:00:00Z");
    assert_eq!(iso8601_utc(1_800_000_000), "2027-01-15T08:00:00Z");
    assert_eq!(iso8601_utc(1_700_000_000), "2023-11-14T22:13:20Z");
}

#[test]
fn ids_accept_only_the_contract_shape() {
    let sixty_three = "a".repeat(63);
    let goods = ["a", "mac-mini", "dgx-spark-1", "0abc", sixty_three.as_str()];
    for good in goods {
        assert!(Ids::is_valid(good), "expected valid id: {good}");
        assert!(is_valid_id(good));
    }

    let sixty_four = "a".repeat(64);
    let bads = [
        "",
        "UPPER",
        "has space",
        "semi;colon",
        "$(reboot)",
        "`id`",
        "a/b",
        "../etc",
        "-lead",
        "x'; DROP TABLE machines;--",
        "<script>",
        sixty_four.as_str(),
        "line\nbreak",
        "trailing\n",
        "tab\t",
        "under_score",
    ];
    for bad in bads {
        assert!(!Ids::is_valid(bad), "expected invalid id: {bad:?}");
    }
}

#[test]
fn ids_semver_and_prefixed_generators() {
    assert!(Ids::is_semver("1.2.3"));
    assert!(is_semver("0.0.0"));
    assert!(Ids::is_semver("10.20.300"));
    for bad in ["1.2", "v1.2.3", "1.2.3; reboot", "1.2.3.4", "", "1.2.3\n", "1.a.3"] {
        assert!(!Ids::is_semver(bad), "expected invalid semver: {bad:?}");
    }

    let rc = prefixed("rc", 12);
    assert!(rc.starts_with("rc-"));
    assert_eq!(rc.len(), 15);
    assert!(Ids::is_valid(&rc));

    let key_id = Ids::prefixed("key-", 16);
    assert!(key_id.starts_with("key-"));
    assert_eq!(key_id.len(), 20);
    assert!(Ids::is_valid(&key_id));

    let tok_id = prefixed_from_token("cmd-", 8, 12);
    assert!(tok_id.starts_with("cmd-"));
    assert_eq!(tok_id.len(), 16);
    assert!(Ids::is_valid(&tok_id));

    let rand_id = Ids::random("w");
    assert!(rand_id.starts_with("w-"));
    assert!(Ids::is_valid(&rand_id));
}

#[test]
fn random_tokens_are_long_and_different() {
    let first = random_token_default();
    let second = random_token(DEFAULT_TOKEN_BYTES);
    assert_ne!(first, second);
    assert_eq!(first.len(), 43);
    assert_eq!(second.len(), 43);
    assert!(!first.chars().any(|c| "+/=".contains(c)));
    assert_eq!(random_bytes(32).len(), 32);
    assert!(random_bytes(0).is_empty());
}

#[test]
fn base64url_encode_and_decode_padded_and_unpadded() {
    let sample: Vec<u8> = (0u8..=255u8).collect();
    let encoded = base64url(&sample);
    assert!(!encoded.contains('+'));
    assert!(!encoded.contains('/'));
    assert!(!encoded.contains('='));
    assert_eq!(base64url_decode(&encoded).as_deref(), Some(sample.as_slice()));

    // 1-byte and 2-byte inputs exercise `==` and `=` padding cases.
    assert_eq!(base64url(b"f"), "Zg");
    assert_eq!(base64url_decode("Zg").as_deref(), Some(b"f".as_slice()));
    assert_eq!(base64url_decode("Zg==").as_deref(), Some(b"f".as_slice()));
    assert_eq!(base64url_decode("Zm8=").as_deref(), Some(b"fo".as_slice()));
    assert_eq!(base64url_decode("Zm8").as_deref(), Some(b"fo".as_slice()));
    assert_eq!(base64url_decode("").as_deref(), Some([].as_slice()));

    // Rejects standard `+`/`/`, impossible length%4 == 1, or bad padding.
    assert_eq!(base64url_decode("a"), None);
    assert_eq!(base64url_decode("ab+d"), None);
    assert_eq!(base64url_decode("ab/d"), None);
    assert_eq!(base64url_decode("Zg="), None);
    assert_eq!(base64url_decode("not base64 !!"), None);
}

#[test]
fn sha256_known_vector_and_bytes() {
    assert_eq!(
        sha256_hex("abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
}

#[test]
fn constant_time_equal_handles_same_and_different_lengths() {
    assert!(constant_time_eq("abc", "abc"));
    assert!(constant_time_eq("", ""));
    assert!(!constant_time_eq("abc", "abd"));
    assert!(!constant_time_eq("abc", "abcd"));
    assert!(!constant_time_eq("abcd", "abc"));
    assert!(!constant_time_eq("", "a"));
    assert!(!constant_time_eq("a", ""));
}

#[test]
fn secret_box_seal_and_open_roundtrip_with_fresh_nonces() {
    let dir = TempDir::new().expect("tempdir");
    let key_path = dir.path().join("root.key");
    let sbox = SecretBox::load_or_create(&key_path).expect("create box");
    let first = sbox.seal("machine-secret").expect("seal 1");
    let second = sbox.seal("machine-secret").expect("seal 2");
    assert_ne!(first, second);
    assert!(!first.contains("machine-secret"));
    assert_eq!(sbox.open(&first).expect("open 1"), "machine-secret");
    assert_eq!(sbox.open(&second).expect("open 2"), "machine-secret");
    assert_eq!(sbox.open(&sbox.seal("").expect("seal empty")).expect("open empty"), "");
}

#[test]
fn secret_box_tampered_or_foreign_data_does_not_open() {
    let dir = TempDir::new().expect("tempdir");
    let sbox = SecretBox::load_or_create(&dir.path().join("k1.key")).expect("k1");
    let other = SecretBox::load_or_create(&dir.path().join("k2.key")).expect("k2");
    let sealed = sbox.seal("x").expect("seal");

    assert_eq!(other.open(&sealed), Err(SecretBoxError::CannotOpen));
    let tampered = format!("{}AA", &sealed[..sealed.len() - 2]);
    assert_eq!(sbox.open(&tampered), Err(SecretBoxError::CannotOpen));
    for junk in ["", "not base64 !!", "AAAA"] {
        assert_eq!(sbox.open(junk), Err(SecretBoxError::CannotOpen), "junk={junk}");
    }
}

#[test]
fn secret_box_key_file_created_private_and_reused_and_loose_refused() {
    let dir = TempDir::new().expect("tempdir");
    let file = dir.path().join("root.key");
    let first = SecretBox::load_or_create(&file).expect("create");
    let mode = fs::metadata(&file).expect("meta").permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let raw_key_text = fs::read_to_string(&file).expect("read key");
    assert_eq!(raw_key_text.len(), 43);

    let reopened = SecretBox::load_or_create(&file).expect("reopen");
    let ct = first.seal("again").expect("seal");
    assert_eq!(reopened.open(&ct).expect("open"), "again");

    // Loose permissions (0644) must fail with LooseKeyFile.
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).expect("chmod 644");
    assert_eq!(
        SecretBox::load_or_create(&file).unwrap_err(),
        SecretBoxError::LooseKeyFile
    );

    // Broken short key with 0600 must fail with BadKeyFile.
    let broken = dir.path().join("broken.key");
    fs::write(&broken, b"short").expect("write broken");
    fs::set_permissions(&broken, fs::Permissions::from_mode(0o600)).expect("chmod 600");
    assert_eq!(
        SecretBox::load_or_create(&broken).unwrap_err(),
        SecretBoxError::BadKeyFile
    );
    assert_eq!(
        SecretBox::from_key_bytes(&[0u8; 31]).unwrap_err(),
        SecretBoxError::BadKeyFile
    );
}

#[test]
fn secret_box_matches_apple_cryptokit_aes_gcm_and_hkdf_hmac_vectors() {
    let key_bytes: Vec<u8> = (0u8..32u8).collect();
    let nonce_bytes: Vec<u8> = (100u8..112u8).collect();
    let sbox = SecretBox::from_key_bytes(&key_bytes).expect("valid 32B key");

    // Exact combined base64url vector generated from Apple CryptoKit AES.GCM.seal:
    let expected_b64u = "ZGVmZ2hpamtsbW5vIH6yChbJO_tKAyyNqBMDnidawhPOR91s7C_PgKt0MFIy";
    let sealed = sbox
        .seal_with_nonce("hello metaservice", &nonce_bytes)
        .expect("deterministic seal");
    assert_eq!(sealed, expected_b64u);
    assert_eq!(
        sbox.open(expected_b64u).expect("open CryptoKit ciphertext"),
        "hello metaservice"
    );

    // Exact HKDF<SHA256> (omitted salt) + HMAC<SHA256> vectors from Apple CryptoKit:
    assert_eq!(
        sbox.signature("7:macmini|5:w-123", "vm-origin"),
        "25d393169e0b5103c49f501c4cebe9c7fc033e185a395cf673e2746b869b8fcb"
    );
    assert_eq!(
        sbox.signature("sbx-abc123", "sandbox-access-token"),
        "5b5e49908a3cd12a563a1126873f45ec6b5482ce8db6dc80d21a90ff44acbc96"
    );
}

#[test]
fn throttle_limits_recovers_is_full_and_purges_expired() {
    let clock = Arc::new(ManualClock::default());
    let throttle = Throttle::with_clock(clock.clone());
    for _ in 0..3 {
        assert!(throttle.allow("ip", 3, 60.0));
    }
    assert!(!throttle.allow("ip", 3, 60.0));
    assert!(throttle.allow("other", 3, 60.0));
    clock.advance(61.0);
    assert!(throttle.allow("ip", 3, 60.0));

    // is_full does not count a hit.
    let clock2 = Arc::new(ManualClock::default());
    let t2 = Throttle::with_clock(clock2.clone());
    assert!(!t2.is_full("k", 2));
    assert!(t2.allow("k", 2, 60.0));
    assert!(!t2.is_full("k", 2));
    assert!(t2.allow("k", 2, 60.0));
    assert!(t2.is_full("k", 2));
    assert!(t2.is_full("k", 2));
    clock2.advance(60.0);
    assert!(!t2.is_full("k", 2));

    // Refuses when full (fails closed at max_keys), then recovers after lazy drop_expired (> max_keys / 2).
    let clock3 = Arc::new(ManualClock::default());
    let t3 = Throttle::new(clock3.clone(), 2);
    assert!(t3.allow("a", 5, 60.0));
    assert!(t3.allow("b", 5, 60.0));
    assert!(!t3.allow("c", 5, 60.0));
    clock3.advance(61.0);
    assert!(t3.allow("c", 5, 60.0));
}
