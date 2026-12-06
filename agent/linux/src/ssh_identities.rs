//! The SSH key identities of the user this helper runs as: the names and emails in the comments of `~/.ssh/authorized_keys`, nothing more.
//! Where it lives: Linux helper, this file; the panel asks the parent, the parent asks this route (`GET /v1/ssh-identities`).
//!
//! The key material (the long base64 blob in the middle of every line) NEVER leaves this module: the parser keeps only the first field
//! (the key type) and everything after the blob (the comment, usually a name or email). Tests below assert the blob is absent from the answer.
use serde::Serialize;

/// The file read, under the home of the user the helper runs as.
pub const AUTHORIZED_KEYS_RELATIVE_PATH: [&str; 3] = [".ssh", "authorized_keys", ""];
/// Field names of the answer.
const FIELD_IDENTITIES: &str = "identities";
const FIELD_COUNT: &str = "count";
const FIELD_PATH: &str = "path";

/// One key's public identity: its type (`ssh-ed25519`, `ssh-rsa`, …) and its comment (usually a name or email, possibly empty).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SshIdentity {
    pub comment: String,
    #[serde(rename = "type")]
    pub kind: String,
}

/// The answer to `GET /v1/ssh-identities`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Identities {
    pub identities: Vec<SshIdentity>,
    pub count: usize,
    pub path: String,
}

/// `~/.ssh/authorized_keys` of the user the helper runs as.
pub fn authorized_keys_path() -> String {
    let mut path = std::env::var("HOME").unwrap_or_default();
    for part in AUTHORIZED_KEYS_RELATIVE_PATH {
        if !path.is_empty() || path.ends_with('/') {
            path.push('/');
        }
        path.push_str(part);
    }
    path
}

/// The identities of one authorized_keys text. Comment lines (`#`), blank lines and malformed lines are skipped;
/// a key line is `type blob [comment…]`, and only the type and the comment survive here.
pub fn parse(text: &str) -> Vec<SshIdentity> {
    text.lines().filter_map(key_identity).collect()
}

/// One line to one identity, or None when the line is not a key line.
fn key_identity(line: &str) -> Option<SshIdentity> {
    let (kind, rest) = line.split_once(' ')?;
    (is_key_type(kind)).then(|| SshIdentity {
        comment: comment(rest).unwrap_or_default(),
        kind: kind.to_string(),
    })
}

/// The first field must be a known key type, so options or other words can never stand in for it.
fn is_key_type(kind: &str) -> bool {
    matches!(kind, "ssh-ed25519" | "ssh-rsa" | "ecdsa-sha2-nistp256" | "ecdsa-sha2-nistp384" | "ecdsa-sha2-nistp521" | "sk-ssh-ed25519@openssh.com" | "sk-ecdsa-sha2-nistp256@openssh.com")
}

/// Everything after the key blob, trimmed; None when there is nothing after the blob (the key has no comment).
fn comment(after_type: &str) -> Option<String> {
    let (_, rest) = after_type.split_once(' ')?;
    Some(rest.trim().to_string())
}

/// Reads the file and answers with the identities, the count and the path. A missing or unreadable file answers with no keys;
/// the reason goes to the error log and is never sent back (the answer carries no key material).
pub fn read(path: &str) -> Identities {
    let identities = std::fs::read_to_string(path).map(|text| parse(&text));
    match identities {
        Ok(identities) => Identities { count: identities.len(), identities, path: path.to_string() },
        Err(cause) => {
            eprintln!("ssh-identities: cannot read {path}: {cause}");
            Identities { count: 0, identities: Vec::new(), path: path.to_string() }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ED25519_BLOB: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIExampleExampleExampleExampleExampleExample01";
    const RSA_BLOB: &str = "AAAAB3NzaC1yc2EAAAADAQABAAABgQExample";
    /// A full key line as authorized_keys stores it: type, blob, comment.
    fn ed25519_line(comment: &str) -> String {
        format!("ssh-ed25519 {ED25519_BLOB} {comment}")
    }

    #[test]
    fn an_email_comment_and_the_type_survive() {
        let keys = parse(&format!("{}\n", ed25519_line("k.massidik@gmail.com")));
        assert_eq!(keys, vec![SshIdentity { comment: "k.massidik@gmail.com".into(), kind: "ssh-ed25519".into() }]);
    }

    #[test]
    fn a_key_without_a_comment_has_an_empty_comment() {
        let keys = parse(&format!("ssh-ed25519 {ED25519_BLOB}\n"));
        assert_eq!(keys, vec![SshIdentity { comment: String::new(), kind: "ssh-ed25519".into() }]);
    }

    #[test]
    fn other_key_types_are_kept_with_their_comment() {
        let keys = parse(&format!("ssh-rsa {RSA_BLOB} deploy@ci\n"));
        assert_eq!(keys, vec![SshIdentity { comment: "deploy@ci".into(), kind: "ssh-rsa".into() }]);
    }

    #[test]
    fn comments_blank_and_malformed_lines_are_skipped() {
        let text = format!("# a note\n\n   \n{}\nssh-rsa {RSA_BLOB}\njust-two-words\nnotakey a b c\n", ed25519_line("a@b.c"));
        let keys = parse(&text);
        assert_eq!(keys, vec![
            SshIdentity { comment: "a@b.c".into(), kind: "ssh-ed25519".into() },
            SshIdentity { comment: String::new(), kind: "ssh-rsa".into() },
        ]);
    }

    #[test]
    fn unknown_first_fields_are_skipped_so_options_cannot_stand_in_for_a_type() {
        assert!(parse(&format!("command=\"backup\" {ED25519_BLOB} x@y\n")).is_empty());
        assert!(parse("banana blob comment").is_empty());
    }

    #[test]
    fn the_answer_matches_the_contract_and_never_carries_the_blob() {
        let text = format!("# note\n{}\nssh-rsa {RSA_BLOB} office-mac\n", ed25519_line("clawd-vm@tencent -> office-mac"));
        let answer = read_answer(&text);
        assert_eq!(answer[FIELD_COUNT], 2);
        let identities = answer[FIELD_IDENTITIES].as_array().unwrap();
        assert_eq!(identities[0], serde_json::json!({"comment": "clawd-vm@tencent -> office-mac", "type": "ssh-ed25519"}));
        assert_eq!(identities[1], serde_json::json!({"comment": "office-mac", "type": "ssh-rsa"}));
        for secret in [ED25519_BLOB, RSA_BLOB] {
            assert!(!answer.to_string().contains(secret), "the key blob leaked into the answer");
        }
    }

    #[test]
    fn a_missing_file_answers_with_no_keys_and_still_names_the_path() {
        let answer = serde_json::to_value(read("/no-such-place/authorized_keys")).unwrap();
        assert_eq!(answer[FIELD_COUNT], 0);
        assert_eq!(answer[FIELD_IDENTITIES], serde_json::json!([]));
        assert_eq!(answer[FIELD_PATH], "/no-such-place/authorized_keys");
    }

    /// The answer document exactly as the route sends it.
    fn read_answer(text: &str) -> serde_json::Value {
        let identities = parse(text);
        serde_json::to_value(Identities { count: identities.len(), identities, path: "/tmp/authorized_keys".into() }).unwrap()
    }
}
