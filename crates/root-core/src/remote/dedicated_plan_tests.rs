use super::*;
use std::process::Command;

fn options(ram: Option<i64>) -> RemoteInstallOptions {
    let mut value = RemoteInstallOptions::defaults("office-linux", "/home/kurnia", "incus", "http://192.168.100.40:9102", None);
    value.settings.ram_allowance_mb = ram;
    value
}

fn shell_accepts(text: &str) -> bool {
    Command::new("/bin/sh").args(["-n", "-c", text]).status().map(|s| s.success()).unwrap_or(false)
}

fn admin_commands(steps: &[PlannedStep]) -> Vec<String> {
    steps
        .iter()
        .flat_map(|s| s.operations.iter())
        .filter_map(|o| match o {
            RemoteOperation::RunAsAdmin { command } => Some(command.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn steps_are_in_order_and_all_admin_work_is_marked() {
    let steps = DedicatedPlan::make(&options(None), Some(9_000_000));
    let ids: Vec<&str> = steps.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, ["user", "folder", "agent", "enroll", "unit", "start"]);
    for step in &steps {
        assert!(!step.changes.is_empty(), "{} says what it changes", step.id);
    }
    assert!(steps[0].operations.iter().all(|o| matches!(o, RemoteOperation::RunAsAdmin { .. })));
}

#[test]
fn unit_is_hardened_and_caps_memory() {
    let text = DedicatedPlan::unit_text(&options(Some(8192)));
    for line in ["User=metaservice", "NoNewPrivileges=yes", "ProtectSystem=strict", "ReadWritePaths=/opt/metaservice", "PrivateTmp=yes", "MemoryMax=8192M"] {
        assert!(text.contains(line), "{line}");
    }
    assert!(text.contains("'--bind' '127.0.0.1'"), "listens on loopback only");
    assert!(!DedicatedPlan::unit_text(&options(None)).contains("MemoryMax"), "no cap when no allowance was set");
}

#[test]
fn every_command_and_script_is_valid_shell() {
    let mut commands = admin_commands(&DedicatedPlan::make(&options(None), None));
    commands.push(DedicatedPlan::before_script());
    commands.push(DedicatedPlan::remove_script());
    for command in commands {
        assert!(shell_accepts(&command), "{command}");
    }
}

#[test]
fn nothing_existing_is_modified() {
    let steps = DedicatedPlan::make(&options(None), None);
    let text = format!("{:?}{}", steps.iter().flat_map(|s| s.operations.iter()).collect::<Vec<_>>(), DedicatedPlan::before_script());
    for forbidden in ["apt ", "yum ", "dnf ", "usermod", "sed -i", "visudo", "/etc/ssh", "sudoers"] {
        assert!(!text.contains(forbidden), "{forbidden}");
    }
}

#[test]
fn removal_refuses_without_a_record() {
    assert!(DedicatedPlan::remove_script().contains("not a MetaService box"));
    assert!(DedicatedPlan::before_script().contains("exit 20"));
}

#[test]
fn unit_text_is_byte_exact_without_memory() {
    let text = DedicatedPlan::unit_text(&options(None));
    assert!(text.contains("TasksMax=512\n\n[Install]\nWantedBy=multi-user.target\n"), "{text}");
    assert!(DedicatedPlan::unit_text(&options(Some(1))).contains("TasksMax=512\nMemoryMax=1M\n\n[Install]"));
}
