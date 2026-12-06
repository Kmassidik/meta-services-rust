//! What ssh's own words (its exit status and error text) mean.
//! ssh says nothing at all when a server just drops the connection, so an empty answer with status 255 is "closed".

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SshErrorKind {
    LoginRefused,
    HostKeyChanged,
    Unreachable,
    Closed,
    Other,
}

const UNREACHABLE_WORDS: [&str; 6] = [
    "connection refused", "no route to host", "timed out", "network is unreachable", "could not resolve", "operation timed out",
];
const CLOSED_WORDS: [&str; 4] = ["connection closed", "connection reset", "kex_exchange_identification", "broken pipe"];
const DENIED_OPEN: &str = "permission denied (";
const DROPPED_STATUS: i32 = 255;

pub struct SshErrors;

impl SshErrors {
    /// The logins a server says it accepts, from its refusal. None when ssh did not say.
    pub fn methods(errors: &str) -> Option<Vec<String>> {
        let text = errors.to_lowercase();
        let start = text.find(DENIED_OPEN)? + DENIED_OPEN.len();
        let rest = &text[start..];
        let close = rest.find(')')?;
        let list = rest[..close]
            .split(',')
            .filter(|p| !p.is_empty())
            .map(|p| p.trim_matches(|c| c == ' ' || c == '\t').to_string())
            .collect();
        Some(list)
    }

    /// True when the refusal lists only public keys: no password can ever work.
    pub fn offers_only_keys(errors: &str) -> bool {
        let Some(methods) = Self::methods(errors) else { return false };
        let has = |m: &str| methods.iter().any(|x| x == m);
        has("publickey") && !has("password") && !has("keyboard-interactive")
    }

    /// Windows' OpenSSH says that `sh` is "not recognized". No Mac or Linux login says that.
    pub fn looks_like_windows(errors: &str) -> bool {
        errors.to_lowercase().contains("is not recognized as")
    }

    pub fn classify(status: i32, errors: &str) -> SshErrorKind {
        let lowered = errors.to_lowercase();
        let text = lowered.trim();
        if text.contains("permission denied") {
            return SshErrorKind::LoginRefused;
        }
        if text.contains("host key verification failed") || text.contains("identification has changed") {
            return SshErrorKind::HostKeyChanged;
        }
        if UNREACHABLE_WORDS.iter().any(|w| text.contains(w)) {
            return SshErrorKind::Unreachable;
        }
        if CLOSED_WORDS.iter().any(|w| text.contains(w)) || (text.is_empty() && status == DROPPED_STATUS) {
            return SshErrorKind::Closed;
        }
        SshErrorKind::Other
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(errors: &str) -> SshErrorKind {
        SshErrors::classify(255, errors)
    }

    #[test]
    fn a_refused_login_is_recognised() {
        assert_eq!(kind("mac@127.0.0.1: Permission denied (publickey)."), SshErrorKind::LoginRefused);
        assert_eq!(kind("Permission denied, please try again."), SshErrorKind::LoginRefused);
    }

    #[test]
    fn a_server_that_lists_only_keys_takes_no_passwords() {
        assert!(SshErrors::offers_only_keys("lucacadalora@192.168.0.10: Permission denied (publickey)."));
        assert!(SshErrors::offers_only_keys("Permission denied (publickey,gssapi-with-mic)."));
        assert!(!SshErrors::offers_only_keys("Permission denied (publickey,password)."));
        assert!(!SshErrors::offers_only_keys("Permission denied (publickey,keyboard-interactive)."));
        assert!(!SshErrors::offers_only_keys("Permission denied, please try again."));
        assert!(!SshErrors::offers_only_keys(""));
    }

    #[test]
    fn the_accepted_logins_are_read_from_the_refusal() {
        let v = |l: &[&str]| Some(l.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(SshErrors::methods("x@10.0.0.9: Permission denied (publickey,password,keyboard-interactive)."), v(&["publickey", "password", "keyboard-interactive"]));
        assert_eq!(SshErrors::methods("Permission denied (publickey)."), v(&["publickey"]));
        assert_eq!(SshErrors::methods("Permission denied, please try again."), None);
        assert_eq!(SshErrors::methods("Connection refused"), None);
    }

    #[test]
    fn a_changed_host_key_is_recognised() {
        assert_eq!(kind("@@@ WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED! @@@"), SshErrorKind::HostKeyChanged);
        assert_eq!(kind("Host key verification failed."), SshErrorKind::HostKeyChanged);
    }

    #[test]
    fn an_unreachable_computer_is_recognised() {
        for text in [
            "ssh: connect to host 10.0.0.9 port 22: Connection refused", "ssh: connect to host 10.0.0.9 port 22: No route to host",
            "Connection timed out during banner exchange", "ssh: Could not resolve hostname nope",
            "ssh: connect to host 10.0.0.9 port 22: Operation timed out", "Network is unreachable",
        ] {
            assert_eq!(kind(text), SshErrorKind::Unreachable, "{text}");
        }
    }

    #[test]
    fn a_server_that_drops_the_connection_is_recognised_even_when_ssh_says_nothing() {
        assert_eq!(kind(""), SshErrorKind::Closed);
        assert_eq!(kind("   \n"), SshErrorKind::Closed);
        assert_eq!(kind("Connection closed by 10.0.0.9 port 22"), SshErrorKind::Closed);
        assert_eq!(kind("kex_exchange_identification: read: Connection reset by peer"), SshErrorKind::Closed);
        assert_eq!(kind("client_loop: send disconnect: Broken pipe"), SshErrorKind::Closed);
    }

    #[test]
    fn anything_else_is_other() {
        assert_eq!(kind("something odd happened"), SshErrorKind::Other);
        assert_eq!(SshErrors::classify(1, ""), SshErrorKind::Other);
    }

    #[test]
    fn a_refusal_wins_over_an_empty_looking_text() {
        assert_eq!(kind("Permission denied (publickey).\nConnection closed by 10.0.0.9"), SshErrorKind::LoginRefused);
    }

    #[test]
    fn windows_is_recognised_by_its_own_words() {
        assert!(SshErrors::looks_like_windows("'sh' is not recognized as an internal or external command"));
        assert!(!SshErrors::looks_like_windows("sh: command not found"));
    }
}
