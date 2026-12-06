use super::*;

const SECRET: &str = "Fake-Pass-9f3a";

#[test]
fn it_prints_as_hidden_in_every_way_it_can_be_printed() {
    let password = SudoPassword::new(SECRET);
    assert_eq!(format!("{password}"), "<hidden>");
    assert_eq!(format!("{password:?}"), "<hidden>");
    assert_eq!(format!("{password:#?}"), "<hidden>");
}

#[test]
fn standard_input_is_the_password_and_a_line_end_and_nothing_for_an_empty_one() {
    assert_eq!(SudoPassword::new(SECRET).standard_input(), format!("{SECRET}\n").into_bytes());
    assert!(SudoPassword::new("").standard_input().is_empty());
    assert!(SudoPassword::new("").is_empty());
}

#[test]
fn redacted_blanks_every_copy_and_leaves_other_text_alone() {
    let password = SudoPassword::new(SECRET);
    assert_eq!(password.redacted(&format!("a {SECRET} b {SECRET}")), "a *** b ***");
    assert_eq!(password.redacted("nothing here"), "nothing here");
    assert_eq!(SudoPassword::new("").redacted("same"), "same");
}

#[test]
fn wipe_forgets_it() {
    let password = SudoPassword::new(SECRET);
    password.wipe();
    assert!(password.is_empty());
    assert!(password.standard_input().is_empty());
    assert_eq!(password.redacted(SECRET), SECRET, "nothing is kept to compare with");
}
