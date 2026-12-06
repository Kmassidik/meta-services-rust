//! Why "Install it for me" did not finish, in words the person can act on. None of these texts holds the password.

use super::install_missing_scripts::InstallMissingScripts;
use super::sudo_password::SudoPassword;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MissingFailure {
    WrongPassword,
    NotAllowed,
    NeedsPassword,
    NeedsTerminal,
    NoSudo,
    /// The install itself stopped; the text is what the script said (already without the password).
    Stopped(String),
    Unknown,
}

impl MissingFailure {
    /// A short fixed name for the audit log. Never the text of an error, which came from the other computer.
    pub fn audit_name(&self) -> &'static str {
        match self {
            MissingFailure::WrongPassword => "wrong_password",
            MissingFailure::NotAllowed => "not_allowed",
            MissingFailure::NeedsPassword => "needs_password",
            MissingFailure::NeedsTerminal => "needs_terminal",
            MissingFailure::NoSudo => "no_sudo",
            MissingFailure::Stopped(_) | MissingFailure::Unknown => "install_failed",
        }
    }

    pub fn message(&self) -> String {
        match self {
            MissingFailure::WrongPassword => "sudo did not accept that password. Check it and try again.".into(),
            MissingFailure::NotAllowed => "that user is not allowed to use sudo on that computer, so MetaService cannot install anything there.".into(),
            MissingFailure::NeedsPassword => "that computer asks for a password for sudo. Type it in the password field.".into(),
            MissingFailure::NeedsTerminal => "sudo on that computer only works from a terminal window (requiretty), so it cannot be used from here.".into(),
            MissingFailure::NoSudo => "sudo is not installed on that computer.".into(),
            MissingFailure::Stopped(text) => text.clone(),
            MissingFailure::Unknown => "the install stopped and that computer did not say why.".into(),
        }
    }
}

/// Reads what came back from the one sudo command: success, or the reason in words.
pub struct MissingOutcome;

const LONGEST_TEXT: usize = 400;
const WRONG_PASSWORD_WORDS: [&str; 5] = [
    "incorrect password",
    "try again",
    "no password was provided",
    "authentication failed",
    "authentication failure",
];
const NOT_ALLOWED_WORDS: [&str; 5] = [
    "is not in the sudoers",
    "may not run sudo",
    "not allowed to execute",
    "not allowed to run sudo",
    "is not allowed to",
];
const TERMINAL_WORDS: [&str; 3] = ["no tty present", "a terminal is required", "must have a tty"];

fn contains_any(text: &str, words: &[&str]) -> bool {
    words.iter().any(|word| text.contains(word))
}

fn trim_blanks(text: &str) -> &str {
    text.trim_matches(|c: char| c == ' ' || c == '\t')
}

impl MissingOutcome {
    pub fn read(status: i32, output: &str, errors: &str, password: &SudoPassword) -> Option<MissingFailure> {
        let lines: Vec<&str> = output.split(['\n', '\r']).filter(|line| !line.is_empty()).collect();
        if lines.contains(&InstallMissingScripts::DONE_MARKER) && status == 0 {
            return None;
        }
        if !lines.contains(&InstallMissingScripts::OK_MARKER) {
            return Some(Self::sudo_failure(errors));
        }
        Some(MissingFailure::Stopped(password.redacted(&Self::script_message(&lines))))
    }

    fn sudo_failure(errors: &str) -> MissingFailure {
        let text = errors.to_lowercase();
        if text.contains("password is required") {
            return MissingFailure::NeedsPassword;
        }
        if text.contains("sudo: command not found") || text.contains("sudo: not found") {
            return MissingFailure::NoSudo;
        }
        if contains_any(&text, &TERMINAL_WORDS) {
            return MissingFailure::NeedsTerminal;
        }
        if contains_any(&text, &NOT_ALLOWED_WORDS) {
            return MissingFailure::NotAllowed;
        }
        if contains_any(&text, &WRONG_PASSWORD_WORDS) {
            return MissingFailure::WrongPassword;
        }
        MissingFailure::Unknown
    }

    fn script_message(lines: &[&str]) -> String {
        let marker = InstallMissingScripts::ERROR_MARKER;
        let detail = InstallMissingScripts::DETAIL_MARKER;
        let Some(first) = lines.iter().find(|line| line.starts_with(marker)) else {
            return MissingFailure::Unknown.message();
        };
        let reason = trim_blanks(&first[marker.len()..]);
        let more: Vec<&str> = lines
            .iter()
            .filter(|line| line.starts_with(detail))
            .map(|line| trim_blanks(&line[detail.len()..]))
            .collect();
        let more = more.join(" ");
        let text = if more.is_empty() { reason.to_string() } else { format!("{reason} ({more})") };
        text.chars().take(LONGEST_TEXT).collect()
    }
}

#[cfg(test)]
#[path = "missing_failure_tests.rs"]
mod tests;
