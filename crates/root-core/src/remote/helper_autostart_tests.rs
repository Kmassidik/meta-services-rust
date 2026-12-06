use super::*;
use crate::remote::plan_scripts::{PlanScripts, RemovedKey};
use crate::remote::remote_install_options::RemoteInstallOptions;

#[test]
fn the_install_line_runs_the_verb_in_the_box_and_always_ends_with_the_exit_marker() {
    let line = HelperAutostart::install_script("/home/kurnia/metaservice-box");
    assert!(line.contains("cd '/home/kurnia/metaservice-box' && ./bin/metaservice-agent autostart on --box '/home/kurnia/metaservice-box' >> logs/agent.log 2>&1;"), "{line}");
    assert!(line.contains("echo \"ms-autostart-exit: $?\""), "the marker comes after the verb whatever it did");
    assert!(HelperAutostart::install_script("/tmp/it's a box").contains("'/tmp/it'\\''s a box'"), "paths are quoted");
    assert!(!line.contains("sudo"));
}

#[test]
fn the_exit_code_is_the_whole_answer() {
    use AutostartResult::*;
    assert_eq!(HelperAutostart::result("ms-autostart-exit: 0\nms-autostart-system: Linux\n"), Effective);
    assert_eq!(HelperAutostart::result("ms-autostart-exit: 3\n"), NeedsOwner);
    assert_eq!(HelperAutostart::result("ms-autostart-exit: 1\n"), Failed);
    assert_eq!(HelperAutostart::result("ms-autostart-exit: 127\n"), Failed);
    assert_eq!(HelperAutostart::result(""), Failed, "no marker is a failure");
    assert_eq!(HelperAutostart::result("ms-autostart-exit: banana\n"), Failed);
    assert_eq!(HelperAutostart::result("ms-autostart-exit: 0\nms-autostart-exit: 3\n"), NeedsOwner, "the last marker counts");
}

#[test]
fn the_computer_says_whether_it_is_a_mac() {
    assert!(HelperAutostart::is_mac("ms-autostart-exit: 3\nms-autostart-system: Darwin\n"));
    assert!(!HelperAutostart::is_mac("ms-autostart-exit: 3\nms-autostart-system: Linux\n"));
    assert!(!HelperAutostart::is_mac(""));
}

#[test]
fn exit_three_is_a_plain_note_with_the_one_step_for_the_owner() {
    let linux = HelperAutostart::install_sentence(AutostartResult::NeedsOwner, false, "kurnia");
    assert!(linux.contains("`sudo loginctl enable-linger kurnia`"), "{linux}");
    let mac = HelperAutostart::install_sentence(AutostartResult::NeedsOwner, true, "kurnia");
    assert!(mac.contains("automatic login") && !mac.contains("sudo"), "{mac}");
    assert!(!linux.to_lowercase().contains("fail") && !mac.to_lowercase().contains("fail"), "never worded as a failure");
}

#[test]
fn a_login_that_is_not_a_plain_name_never_reaches_the_sudo_line() {
    let hostile = HelperAutostart::install_sentence(AutostartResult::NeedsOwner, false, "a; rm -rf /");
    assert!(!hostile.contains("rm -rf"), "{hostile}");
    assert!(hostile.contains("enable-linger <login>"));
}

#[test]
fn the_other_words_are_fixed_text() {
    assert!(HelperAutostart::install_sentence(AutostartResult::Effective, false, "k").contains("starts again by itself"));
    let failed = HelperAutostart::install_sentence(AutostartResult::Failed, false, "k");
    assert!(failed.contains("logs/agent.log") && failed.contains("start.sh"), "{failed}");
}

#[test]
fn the_install_plan_no_longer_says_the_machine_stays_offline_after_a_restart() {
    let options = RemoteInstallOptions::defaults("mini", "/home/k", "incus", "http://127.0.0.1:9100", None);
    let plan = InstallPlan::make(options, None).unwrap();
    let text = plan.steps.iter().find(|s| s.id == "start").unwrap().changes.join(" ");
    assert!(!text.contains("does not start again by itself"), "{text}");
    assert!(text.contains("systemd user unit") && text.contains("LaunchAgent") && text.contains("no admin rights"), "{text}");
}

#[test]
fn the_box_removal_takes_the_user_unit_away_without_sudo_and_before_stop_sh() {
    let script = PlanScripts::remove_script("/home/k/metaservice-box", None::<&RemovedKey>, false);
    for part in ["$HOME/.config/systemd/user/metaservice-agent.service", "systemctl --user disable --now metaservice-agent", "systemctl --user daemon-reload"] {
        assert!(script.contains(part), "{part}");
    }
    for line in script.lines().filter(|l| l.contains("systemctl --user")) {
        assert!(!line.contains("sudo"), "{line}");
    }
    let unit = script.find("systemctl --user disable").unwrap();
    let stop = script.find("stop.sh").unwrap();
    assert!(unit < stop);
}

#[test]
fn the_update_lines_are_the_fixed_block() {
    let lines = HelperAutostart::update_lines();
    assert!(lines.starts_with("./bin/metaservice-agent autostart on --box \"$box\" >> logs/agent.log 2>&1; rc=$?\n      [ \"$rc\" != 0 ] || say updated\n"));
    assert!(lines.ends_with("say updated_no_autostart"));
}
