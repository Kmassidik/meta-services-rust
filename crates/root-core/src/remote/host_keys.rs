//! The SSH host key of a computer, as the operator sees and confirms it before the first login.
//! Pure text handling: the programs that fetch the key are run by the Root.

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use regex::Regex;
use sha2::{Digest, Sha256};
use std::sync::OnceLock;

const FINGERPRINT_PATTERN: &str = r"^SHA256:[A-Za-z0-9+/]{43}$";
const KEY_TYPES: [&str; 3] = ["ssh-ed25519", "ecdsa-sha2-nistp256", "ssh-rsa"];
const DEFAULT_SSH_PORT: i64 = 22;

fn fingerprint_pattern() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(FINGERPRINT_PATTERN).expect("fingerprint pattern"))
}

fn is_newline(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{0B}' | '\u{0C}' | '\u{85}' | '\u{2028}' | '\u{2029}')
}

pub struct HostKeys;

impl HostKeys {
    pub fn is_fingerprint(text: &str) -> bool {
        fingerprint_pattern().is_match(text)
    }

    /// The fingerprint from the answer of `ssh-keygen -lf -`: "256 SHA256:abc... host (ED25519)".
    pub fn parse_fingerprint(keygen_output: &str) -> Option<String> {
        for line in keygen_output.split(is_newline) {
            let parts: Vec<&str> = line.split(' ').filter(|p| !p.is_empty()).collect();
            if parts.len() >= 2 && Self::is_fingerprint(parts[1]) {
                return Some(parts[1].to_string());
            }
        }
        None
    }

    /// The fingerprint of a key line from ssh-keyscan, worked out here (SHA-256 of the key, base64 without padding).
    pub fn fingerprint_of_key_line(line: &str) -> Option<String> {
        let parts: Vec<&str> = line.split(' ').filter(|p| !p.is_empty()).collect();
        if parts.len() != 3 {
            return None;
        }
        let blob = STANDARD.decode(parts[2]).ok()?;
        let digest = Sha256::digest(&blob);
        Some(format!("SHA256:{}", STANDARD.encode(digest).replace('=', "")))
    }

    /// How ssh-keyscan and known_hosts name a computer: the host alone on port 22, "[host]:port" otherwise.
    pub fn spec(host: &str, port: i64) -> String {
        if port == DEFAULT_SSH_PORT {
            return host.to_string();
        }
        format!("[{host}]:{port}")
    }

    /// The one key line to trust from ssh-keyscan: ed25519 first, then ecdsa, then rsa.
    pub fn choose_key(scan_output: &str) -> Option<String> {
        let lines: Vec<&str> = scan_output
            .split(is_newline)
            .filter(|l| !l.is_empty())
            .map(|l| l.trim_matches(|c| c == ' ' || c == '\t'))
            .filter(|l| !l.starts_with('#'))
            .collect();
        for key_type in KEY_TYPES {
            if let Some(line) = lines.iter().find(|l| Self::is_key_line(l, key_type)) {
                return Some((*line).to_string());
            }
        }
        None
    }

    fn is_key_line(line: &str, key_type: &str) -> bool {
        let parts: Vec<&str> = line.split(' ').filter(|p| !p.is_empty()).collect();
        if parts.len() != 3 || parts[1] != key_type {
            return false;
        }
        let encoded = parts[2].chars().all(|c| c.is_alphabetic() || c.is_numeric() || matches!(c, '+' | '/' | '='));
        encoded && !parts[0].starts_with('-')
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCAN: &str = "# 127.0.0.1:64562 SSH-2.0-OpenSSH_10.3\n[127.0.0.1]:64562 ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIKRUY6gfhYEHCBqe";
    const KEYGEN: &str = "256 SHA256:viJuXwpW2hjHvK0w4RKrDuXNL+7r2KuOlPC3VkPukWY [127.0.0.1]:64562 (ED25519)\n";
    const FP: &str = "SHA256:viJuXwpW2hjHvK0w4RKrDuXNL+7r2KuOlPC3VkPukWY";

    #[test]
    fn the_key_line_is_picked_and_the_comment_is_ignored() {
        assert_eq!(
            HostKeys::choose_key(SCAN).as_deref(),
            Some("[127.0.0.1]:64562 ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIKRUY6gfhYEHCBqe")
        );
    }

    #[test]
    fn ed25519_is_preferred_over_ecdsa_and_rsa() {
        let all = "h ssh-rsa AAAArsa\nh ecdsa-sha2-nistp256 AAAAecdsa\nh ssh-ed25519 AAAAed\n";
        assert_eq!(HostKeys::choose_key(all).as_deref(), Some("h ssh-ed25519 AAAAed"));
        assert_eq!(
            HostKeys::choose_key("h ssh-rsa AAAArsa\nh ecdsa-sha2-nistp256 AAAAecdsa\n").as_deref(),
            Some("h ecdsa-sha2-nistp256 AAAAecdsa")
        );
    }

    #[test]
    fn odd_lines_are_never_trusted() {
        for text in ["", "# only a comment", "h ssh-dss AAAA", "h ssh-ed25519", "h ssh-ed25519 AAAA extra", "-h ssh-ed25519 AAAA", "h ssh-ed25519 AA;AA", "h ssh-ed25519 AA AA"] {
            assert_eq!(HostKeys::choose_key(text), None, "{text}");
        }
    }

    #[test]
    fn the_fingerprint_is_read_from_what_ssh_keygen_says() {
        assert_eq!(HostKeys::parse_fingerprint(KEYGEN).as_deref(), Some(FP));
        assert_eq!(HostKeys::parse_fingerprint("not a fingerprint"), None);
        assert_eq!(HostKeys::parse_fingerprint("256 MD5:aa:bb host (ED25519)"), None);
    }

    #[test]
    fn the_fingerprint_is_worked_out_here_and_agrees_with_ssh_keygen() {
        let line = "[127.0.0.1]:64562 ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIKRUY6gfhYEHCBqePWrHTNKz2QlJ01FtVVV+kaWAuPPR";
        assert_eq!(HostKeys::fingerprint_of_key_line(line).as_deref(), Some(FP));
        assert_eq!(HostKeys::fingerprint_of_key_line("not a key line"), None);
        assert_eq!(HostKeys::fingerprint_of_key_line("h ssh-ed25519 ***notbase64***"), None);
    }

    #[test]
    fn a_computer_is_named_the_way_known_hosts_names_it() {
        assert_eq!(HostKeys::spec("192.168.100.40", 22), "192.168.100.40");
        assert_eq!(HostKeys::spec("127.0.0.1", 64562), "[127.0.0.1]:64562");
    }

    #[test]
    fn only_a_well_formed_fingerprint_passes() {
        assert!(HostKeys::is_fingerprint(FP));
        for text in ["", "SHA256:short", "sha256:viJuXwpW2hjHvK0w4RKrDuXNL+7r2KuOlPC3VkPukWY", "SHA256:viJuXwpW2hjHvK0w4RKrDuXNL+7r2KuOlPC3VkPukW;", "SHA256:viJuXwpW2hjHvK0w4RKrDuXNL+7r2KuOlPC3VkPukWYY"] {
            assert!(!HostKeys::is_fingerprint(text), "{text}");
        }
    }
}
