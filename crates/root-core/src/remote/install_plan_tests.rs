use super::*;

fn options(change: impl Fn(&mut RemoteInstallOptions)) -> RemoteInstallOptions {
    let mut value = RemoteInstallOptions::defaults("office-mini", "/Users/kurnia", "apple", "http://192.168.100.40:9102", None);
    change(&mut value);
    value
}

fn plan(change: impl Fn(&mut RemoteInstallOptions)) -> Result<InstallPlan, RemoteInstallError> {
    InstallPlan::make(options(change), Some(12 * 1_048_576))
}

fn ids(plan: &InstallPlan) -> Vec<&str> {
    plan.steps.iter().map(|step| step.id.as_str()).collect()
}

fn operations(plan: &InstallPlan) -> Vec<RemoteOperation> {
    plan.steps.iter().flat_map(|step| step.operations.clone()).collect()
}

#[test]
fn the_steps_come_in_the_order_they_must_run() {
    assert_eq!(ids(&plan(|_| {}).unwrap()), ["folder", "agent", "enroll", "start", "key", "manifest"]);
    assert_eq!(ids(&plan(|o| o.install_key = false).unwrap()), ["folder", "agent", "enroll", "start", "manifest"]);
}

#[test]
fn every_step_says_in_plain_words_what_it_changes() {
    let value = plan(|_| {}).unwrap();
    for step in &value.steps {
        assert!(!step.changes.is_empty(), "{}", step.id);
        assert!(step.changes.iter().all(|c| !c.is_empty()), "{}", step.id);
        assert!(!step.label.is_empty());
    }
    let all = value.steps.iter().flat_map(|s| s.changes.clone()).collect::<Vec<_>>().join(" ");
    assert!(all.contains("/Users/kurnia/metaservice-box"));
    assert!(all.contains("12 MB"));
    assert!(all.contains("127.0.0.1:9101"));
    assert!(all.contains("ONE line") && all.contains("authorized_keys") && all.contains("metaservice-office-mini"));
}

#[test]
fn the_folder_level_never_needs_admin_rights() {
    let all = operations(&plan(|_| {}).unwrap());
    assert!(!all.iter().any(|o| matches!(o, RemoteOperation::RunAsAdmin { .. })));
}

#[test]
fn everything_it_creates_is_inside_the_box() {
    let value = plan(|_| {}).unwrap();
    let paths = value.created_paths();
    let box_dir = &value.options.box_dir;
    assert!(paths.iter().all(|p| p == box_dir || p.starts_with(&format!("{box_dir}/"))), "{paths:?}");
    assert_eq!(paths.first().map(String::as_str), Some("/Users/kurnia/metaservice-box"));
    assert!(paths.contains(&"/Users/kurnia/metaservice-box/bin/metaservice-agent".to_string()));
}

#[test]
fn the_only_change_outside_the_box_is_the_one_key_line() {
    let outside = |value: &InstallPlan| -> Vec<RemoteOperation> {
        operations(value)
            .into_iter()
            .filter(|operation| match operation {
                RemoteOperation::MakeFolder { path, .. } | RemoteOperation::PutFile { path, .. } => !path.starts_with("/Users/kurnia/metaservice-box"),
                RemoteOperation::AddKeyLine { .. } | RemoteOperation::RunAsAdmin { .. } => true,
                RemoteOperation::Run { .. } => false,
            })
            .collect()
    };
    assert_eq!(outside(&plan(|_| {}).unwrap()), vec![RemoteOperation::AddKeyLine { file: "/Users/kurnia/.ssh/authorized_keys".to_string() }]);
    let without = plan(|o| o.install_key = false).unwrap();
    assert!(operations(&without).iter().all(|o| !matches!(o, RemoteOperation::AddKeyLine { .. })));
}

#[test]
fn the_manifest_is_the_last_step_so_it_only_exists_when_everything_else_worked() {
    assert_eq!(plan(|_| {}).unwrap().steps.last().map(|s| s.id.as_str()), Some("manifest"));
}

#[test]
fn the_enrollment_token_never_appears_in_a_plan_itself() {
    let value = plan(|_| {}).unwrap();
    let wanted = put_file("/Users/kurnia/metaservice-box/state/enroll.token".to_string(), "600", PlanSource::EnrollToken);
    assert!(operations(&value).contains(&wanted));
    assert!(!format!("{value:?}").to_lowercase().contains("secret"));
}

#[test]
fn a_bad_option_stops_the_whole_plan() {
    assert!(plan(|o| o.box_dir = "/a b".to_string()).is_err());
    assert!(plan(|o| o.name = "Bad".to_string()).is_err());
}
