use super::*;

const ED25519_BLOB: &str =
    "AAAAC3NzaC1lZDI1NTE5AAAAII8umVmLJjfBjjgpC+plmhdOMZ7oWp0XKj9P6E5rrdCA";
const ED25519: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAII8umVmLJjfBjjgpC+plmhdOMZ7oWp0XKj9P6E5rrdCA alice@laptop";
const ECDSA256: &str =
    "ecdsa-sha2-nistp256 AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBANiYMuNazW/GBdZbtWp7qsFDj8PDfufbSHbmJD2u0ydJwCQGFmNRLcqyid3JJ+Vc0B/ipWlx+K7Mj03hVbXX7I= e256";
const ECDSA384: &str =
    "ecdsa-sha2-nistp384 AAAAE2VjZHNhLXNoYTItbmlzdHAzODQAAAAIbmlzdHAzODQAAABhBK/1aPahKGr6Gcp9on59R0OATGIz8R2+QJPVBlGt+iQb7O/h5KjsYwbHL7ULRphpwRaa/aohV/26NVLwRVfVyFwPlAA/c5W6ocgO89e1Eeko8AOG1e3y2L73ILeHZ69TEA== e384";
const ECDSA521: &str =
    "ecdsa-sha2-nistp521 AAAAE2VjZHNhLXNoYTItbmlzdHA1MjEAAAAIbmlzdHA1MjEAAACFBAFNHvKPkoGiAuF5sqyK/u10NYyqWA9q7iT9HyqCRo/Hkob3ogn22wfOLkf8Ycip8gQRTCdqLwTz/G9pARo81B08zQBmoFCPBrWpm4nGJFVZgVGndH7/FLuMfj1a9FC9QgsDm8wDCB8GjgWKHHbgnUB76AgbiuaIksuqhlLGYQGOpYi6Dg== e521";
const RSA2048: &str =
    "ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAABAQCpjv+0FfYhqzfA2bq8UMHAUII0CWOhjuHdMiEcqtk4RWXaUyGtZG3QRAp0/F4va6JsEThO0eYYSGzD2temJTD9kI1fXNFzuyU2VtNuGQtBP+wKPOegU+ed6pgbfcT40EAiTGB+yyw1sSZUk1n1UbdKWpRQe9g0qIqCXKMOuuQCFk3sQ/PMwue9lMCo17/Y+vi11H583LWQuZ+u4/UVMNWS1rMJkVt5QIiRHKCiYJzE/gnsd+fHd/1c/HhyHuu4hWqyvzKKb5PoAqaswBlciZ5utedirtcOimj5iqJfIquScE+i2CZdmZZYbFTPAKl2svyTiR95d110MEOGhV7cTWAf rsa2048";
const RSA1024: &str =
    "ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAAAgQDKBdOhoDmQjrnz4423vslNHz3P2F0FlONiV+RwBZU6zVT1foLyCwr0N/HlmNLWurf9siK33Sa/BqGBEiWU+XMtpGOyeNFSzPU5s8b7a9GdcmE4cQAL8WEL1DrvwWS2j7sQnAtuUs93bbRqDv5D/+1VO0hCudBgnVtzui6FpSh4kw== rsa1024";
const SECURITY_KEY: &str =
    "sk-ssh-ed25519@openssh.com AAAAGnNrLXNzaC1lZDI1NTE5QG9wZW5zc2guY29tAAAAIAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8gAAAABHNzaDo= sk@token";

#[test]
fn allowed_types_match_ssh_keygen_fingerprints_and_optional_comment() {
    let expected = [
        (ED25519, "ssh-ed25519", "SHA256:wcRV5ASFFnhudVdHttpplmBjDQ14KAPHX2yqVl2T2aA"),
        (ECDSA256, "ecdsa-sha2-nistp256", "SHA256:GXnLq8fgk0dAI4/+Xx+OKSlBO2iH1PfqXecB408YnA4"),
        (ECDSA384, "ecdsa-sha2-nistp384", "SHA256:o/5Xcf4a8JOVIXSeMezKiZFADBVb7t+2yw9YwlUsWJw"),
        (ECDSA521, "ecdsa-sha2-nistp521", "SHA256:6aIK7bL5NnJ8zj24mzl3d+YEyZpY/oNQjkcozy2aeb4"),
        (RSA2048, "ssh-rsa", "SHA256:G9tgFNA0fR+pEqZVG0KK+hSeZV+iVbJyOQ/Ht9Y1EBY"),
        (SECURITY_KEY, "sk-ssh-ed25519@openssh.com", "SHA256:nX0hpi5mKbTIJ10yBq5/sLQhiI1Y0RBAqN0drDdgJWs"),
    ];
    for (text, ktype, fp) in expected {
        let parsed = SshKeyRules::parse(text).expect("valid ssh key");
        assert_eq!(parsed.key_type, ktype);
        assert_eq!(parsed.fingerprint, fp, "{ktype}");
        assert_eq!(parsed.line(), text);
    }

    let no_comment = SshKeyRules::parse(&format!("ssh-ed25519 {ED25519_BLOB}")).unwrap();
    assert_eq!(no_comment.comment, "");
    assert_eq!(no_comment.line(), format!("ssh-ed25519 {ED25519_BLOB}"));
}

#[test]
fn options_control_chars_bad_comments_and_lengths_are_refused() {
    for opt in [
        "command=\"touch /tmp/x\"",
        "from=\"10.0.0.1\"",
        "restrict",
        "no-pty",
        "environment=\"A=b\"",
    ] {
        let msg = SshKeyRules::parse(&format!("{opt} {ED25519}"))
            .unwrap_err()
            .message;
        assert!(msg.contains("Options") && msg.contains("not allowed"), "{msg}");
    }
    for ctrl in ["\n", "\r", "\0", "\t", "\x1b", "\x7f"] {
        let msg = SshKeyRules::parse(&format!("{ED25519}{ctrl}"))
            .unwrap_err()
            .message;
        assert!(msg.contains("single line"), "{msg}");
    }
    let base = format!("ssh-ed25519 {ED25519_BLOB}");
    for odd in [
        format!("{base} two words"),
        format!("{base} "),
        format!(" {base}"),
        format!("ssh-ed25519  {ED25519_BLOB}"),
        format!("{base} \"quoted\""),
        format!("{base} $(id)"),
        format!("{base} é"),
        format!("{base} {}", "x".repeat(65)),
    ] {
        assert!(SshKeyRules::parse(&odd).is_err(), "{odd}");
    }
    let over_800 = format!("{base} {}", "a".repeat(800));
    assert!(SshKeyRules::parse(&over_800).unwrap_err().message.contains("too long"));
}

#[test]
fn unsupported_mismatched_damaged_and_weak_rsa_keys_refused() {
    for ktype in ["ssh-dss", "ssh-ed448", "ecdsa-sha2-nistp192", "sk-ecdsa-sha2-nistp256@openssh.com"] {
        let msg = SshKeyRules::parse(&format!("{ktype} {ED25519_BLOB} x"))
            .unwrap_err()
            .message;
        assert!(msg.contains("not supported"), "{msg}");
    }
    assert!(SshKeyRules::parse(&format!("ecdsa-sha2-nistp256 {ED25519_BLOB} x"))
        .unwrap_err()
        .message
        .contains("does not match"));
    assert!(SshKeyRules::parse("ssh-ed25519 not-base64!! x")
        .unwrap_err()
        .message
        .contains("base64"));
    assert!(SshKeyRules::parse("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAII8umVmLJjfBjjgpC+plmhdOMZ7oWp0XKj9P6E5rrdC x")
        .unwrap_err()
        .message
        .contains("base64"));
    assert!(SshKeyRules::parse("ssh-ed25519 AAAAAAAA x")
        .unwrap_err()
        .message
        .contains("damaged"));
    assert!(SshKeyRules::parse(&format!("ssh-ed25519 {ED25519_BLOB}AAAA x"))
        .unwrap_err()
        .message
        .contains("damaged"));

    let weak = SshKeyRules::parse(RSA1024).unwrap_err().message;
    assert!(weak.contains("too weak") && weak.contains("1024"), "{weak}");
}
