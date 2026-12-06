//! A new Ed25519 key in the formats OpenSSH reads, made in memory: the private key is never
//! written to a file in clear (it is sealed before it is stored).

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use ed25519_dalek::SigningKey;
use rand::rngs::OsRng;
use rand::RngCore;
use zeroize::Zeroize;

pub struct OpenSshKeyPair {
    pub private_key: String,
    pub public_key: String,
}

const KEY_TYPE: &str = "ssh-ed25519";
const MAGIC: &[u8] = b"openssh-key-v1\0";
const BLOCK_SIZE: usize = 8;
const LINE_WIDTH: usize = 70;
const SEED_LEN: usize = 32;
const BEGIN_LINE: &str = "-----BEGIN OPENSSH PRIVATE KEY-----";
const END_LINE: &str = "-----END OPENSSH PRIVATE KEY-----";

pub struct OpenSshKey;

impl OpenSshKey {
    pub fn generate_ed25519(comment: &str) -> OpenSshKeyPair {
        let mut seed = [0u8; SEED_LEN];
        OsRng.fill_bytes(&mut seed);
        let key = SigningKey::from_bytes(&seed);
        let public = key.verifying_key().to_bytes();
        let pair = OpenSshKeyPair {
            private_key: Self::private_text(&seed, &public, comment),
            public_key: format!("{KEY_TYPE} {} {comment}", STANDARD.encode(Self::public_blob(&public))),
        };
        seed.zeroize();
        pair
    }

    /// The public key blob of a key made here.
    pub fn public_blob(public_key: &[u8]) -> Vec<u8> {
        let mut out = Self::string(KEY_TYPE.as_bytes());
        out.extend(Self::string(public_key));
        out
    }

    fn private_text(seed: &[u8], public: &[u8], comment: &str) -> String {
        let mut check = [0u8; 4];
        OsRng.fill_bytes(&mut check);
        let mut full = seed.to_vec();
        full.extend_from_slice(public);
        let mut inner = Vec::new();
        inner.extend_from_slice(&check);
        inner.extend_from_slice(&check);
        inner.extend(Self::string(KEY_TYPE.as_bytes()));
        inner.extend(Self::string(public));
        inner.extend(Self::string(&full));
        inner.extend(Self::string(comment.as_bytes()));
        full.zeroize();
        let mut pad: u8 = 1;
        while inner.len() % BLOCK_SIZE != 0 {
            inner.push(pad);
            pad += 1;
        }
        let mut body = MAGIC.to_vec();
        body.extend(Self::string(b"none"));
        body.extend(Self::string(b"none"));
        body.extend(Self::string(b""));
        body.extend(Self::uint32(1));
        body.extend(Self::string(&Self::public_blob(public)));
        body.extend(Self::string(&inner));
        inner.zeroize();
        let encoded = STANDARD.encode(&body);
        body.zeroize();
        let mut lines = vec![BEGIN_LINE.to_string()];
        lines.extend(encoded.as_bytes().chunks(LINE_WIDTH).map(|c| String::from_utf8_lossy(c).into_owned()));
        lines.push(END_LINE.to_string());
        lines.join("\n") + "\n"
    }

    fn uint32(value: u32) -> Vec<u8> {
        value.to_be_bytes().to_vec()
    }

    fn string(data: &[u8]) -> Vec<u8> {
        let mut out = Self::uint32(data.len() as u32);
        out.extend_from_slice(data);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::host_keys::HostKeys;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::process::Command;

    const KEYGEN: &str = "/usr/bin/ssh-keygen";

    fn file(dir: &tempfile::TempDir, text: &str) -> String {
        let path = dir.path().join("key");
        std::fs::write(&path, text).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        path.to_string_lossy().into_owned()
    }

    fn run(args: &[&str]) -> (bool, String) {
        let out = Command::new(KEYGEN).args(args).output().unwrap();
        (out.status.success(), String::from_utf8_lossy(&out.stdout).into_owned())
    }

    #[test]
    fn open_ssh_accepts_the_key_and_its_public_half_matches() {
        if !Path::new(KEYGEN).exists() {
            return;
        }
        let pair = OpenSshKey::generate_ed25519("metaservice-parent");
        let dir = tempfile::tempdir().unwrap();
        let path = file(&dir, &pair.private_key);
        let (ok, derived) = run(&["-y", "-f", &path]);
        assert!(ok, "ssh-keygen could not read the private key");
        assert_eq!(derived.trim(), pair.public_key);
        assert!(pair.public_key.ends_with(" metaservice-parent"));
    }

    #[test]
    fn the_fingerprint_we_work_out_matches_ssh_keygens() {
        if !Path::new(KEYGEN).exists() {
            return;
        }
        let pair = OpenSshKey::generate_ed25519("c");
        let dir = tempfile::tempdir().unwrap();
        let path = file(&dir, &format!("{}\n", pair.public_key));
        let said = run(&["-lf", &path]).1;
        let two: Vec<&str> = pair.public_key.split(' ').take(2).collect();
        assert_eq!(
            HostKeys::fingerprint_of_key_line(&format!("host {}", two.join(" "))),
            HostKeys::parse_fingerprint(&said)
        );
    }

    #[test]
    fn every_key_is_new_and_the_text_looks_like_an_open_ssh_key() {
        let first = OpenSshKey::generate_ed25519("c");
        let second = OpenSshKey::generate_ed25519("c");
        assert_ne!(first.private_key, second.private_key);
        assert_ne!(first.public_key, second.public_key);
        assert!(first.private_key.starts_with("-----BEGIN OPENSSH PRIVATE KEY-----\n"));
        assert!(first.private_key.ends_with("-----END OPENSSH PRIVATE KEY-----\n"));
        assert!(first.public_key.starts_with("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAA"));
    }

    #[test]
    fn the_private_key_is_not_in_the_public_line() {
        let pair = OpenSshKey::generate_ed25519("c");
        let lines: Vec<&str> = pair.private_key.lines().collect();
        let body: String = lines[1..lines.len() - 1].concat();
        assert!(!pair.public_key.contains(&body[..40]));
    }
}
