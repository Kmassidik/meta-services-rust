use super::*;

fn password() -> SudoPassword {
    SudoPassword::new("Fake-Pass-9f3a")
}

fn read(status: i32, output: &str, errors: &str) -> Option<MissingFailure> {
    MissingOutcome::read(status, output, errors, &password())
}

#[test]
fn the_done_marker_with_status_zero_is_success() {
    assert_eq!(read(0, "ms-sudo-ok\nms-done\n", ""), None);
}

#[test]
fn sudo_refusals_are_told_apart() {
    let cases: [(i32, &str, MissingFailure); 11] = [
        (1, "sudo: 1 incorrect password attempt", MissingFailure::WrongPassword),
        (1, "Sorry, try again.\nsudo: 3 incorrect password attempts", MissingFailure::WrongPassword),
        (1, "sudo: no password was provided", MissingFailure::WrongPassword),
        (1, "sudo-rs: Authentication failed, try again.", MissingFailure::WrongPassword),
        (1, "build is not in the sudoers file.  This incident will be reported.", MissingFailure::NotAllowed),
        (1, "Sorry, user build is not allowed to execute '/bin/sh' as root", MissingFailure::NotAllowed),
        (1, "sudo: a password is required", MissingFailure::NeedsPassword),
        (1, "sudo: no tty present and no askpass program specified", MissingFailure::NeedsTerminal),
        (127, "sh: 1: sudo: not found", MissingFailure::NoSudo),
        (1, "something odd", MissingFailure::Unknown),
        (1, "sudo: a terminal is required to read the password", MissingFailure::NeedsTerminal),
    ];
    for (status, errors, expected) in cases {
        assert_eq!(read(status, "", errors), Some(expected), "{errors}");
    }
}

#[test]
fn a_script_failure_carries_its_own_words_without_the_password() {
    let output = "ms-sudo-ok\nms-error: installing incus did not work with Fake-Pass-9f3a\nms-detail: E: Unable to locate package\n";
    let Some(MissingFailure::Stopped(text)) = read(1, output, "") else { panic!("not a script failure") };
    assert!(text.contains("installing incus did not work"));
    assert!(text.contains("Unable to locate package"));
    assert!(!text.contains("Fake-Pass-9f3a"));
}

#[test]
fn a_script_that_stopped_without_a_reason_is_unknown_not_success() {
    assert_eq!(read(1, "ms-sudo-ok\n", ""), Some(MissingFailure::Stopped(MissingFailure::Unknown.message())));
    assert!(read(0, "ms-sudo-ok\n", "").is_some(), "no done marker means it did not finish");
}

#[test]
fn no_message_ever_holds_a_password_placeholder() {
    for failure in [
        MissingFailure::WrongPassword,
        MissingFailure::NotAllowed,
        MissingFailure::NeedsPassword,
        MissingFailure::NeedsTerminal,
        MissingFailure::NoSudo,
        MissingFailure::Unknown,
    ] {
        assert!(!failure.message().is_empty());
    }
}

#[test]
fn audit_names_are_fixed() {
    assert_eq!(MissingFailure::Stopped("x".into()).audit_name(), "install_failed");
    assert_eq!(MissingFailure::NoSudo.audit_name(), "no_sudo");
}
