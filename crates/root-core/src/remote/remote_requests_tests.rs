use super::*;
use crate::remote::remote_login_target::RemoteLoginTarget;
use serde_json::{json, Map, Value};

const FP: &str = "SHA256:viJuXwpW2hjHvK0w4RKrDuXNL+7r2KuOlPC3VkPukWY";

fn data(v: Value) -> Vec<u8> {
    serde_json::to_vec(&v).unwrap()
}

fn merged(base: Value, changes: Value) -> Value {
    let mut map: Map<String, Value> = base.as_object().unwrap().clone();
    for (k, v) in changes.as_object().unwrap() {
        map.insert(k.clone(), v.clone());
    }
    Value::Object(map)
}

fn verify(changes: Value) -> Result<VerifyRequest, crate::strict::InputError> {
    let base = json!({"host": "192.168.100.40", "user": "kurnia", "password": "secret", "fingerprint": FP});
    VerifyRequest::new(&data(merged(base, changes)))
}

fn add(changes: Value) -> Result<RemoteAddRequest, crate::strict::InputError> {
    let base = json!({"host": "192.168.100.40", "user": "kurnia", "use_key": true, "fingerprint": FP, "name": "office-mini"});
    RemoteAddRequest::new(&data(merged(base, changes)))
}

#[test]
fn a_probe_needs_only_a_host() {
    assert_eq!(ProbeRequest::new(&data(json!({"host": "10.0.0.5"}))).unwrap().target.port, 22);
    assert_eq!(ProbeRequest::new(&data(json!({"host": "10.0.0.5", "port": 2222}))).unwrap().target.port, 2222);
    for bad in [json!({"host": "-oProxyCommand=x"}), json!({"host": ""}), json!({"host": "10.0.0.5", "port": 0}), json!({"host": "10.0.0.5", "port": "22"}), json!({"host": "10.0.0.5", "user": "root"}), json!({})] {
        assert!(ProbeRequest::new(&data(bad.clone())).is_err(), "{bad}");
    }
}

#[test]
fn a_password_login_is_read() {
    let request = verify(json!({})).unwrap();
    assert_eq!(request.login, Login::Password("secret".into()));
    let RemoteLoginTarget::Typed { target, fingerprint } = request.target else { panic!("a typed address") };
    assert_eq!(target.user, "kurnia");
    assert_eq!(fingerprint, FP);
}

#[test]
fn the_parents_key_can_be_used_instead_of_a_password() {
    assert_eq!(verify(json!({"password": null, "use_key": true})).unwrap().login, Login::ParentKey);
    let body = json!({"host": "10.0.0.5", "user": "u", "use_key": true, "fingerprint": FP});
    assert_eq!(VerifyRequest::new(&data(body)).unwrap().login, Login::ParentKey);
}

#[test]
fn exactly_one_way_to_log_in_is_required() {
    assert!(verify(json!({"use_key": true})).is_err(), "both");
    assert!(verify(json!({"password": ""})).is_err(), "neither");
    assert!(VerifyRequest::new(&data(json!({"host": "10.0.0.5", "user": "u", "fingerprint": FP}))).is_err());
}

#[test]
fn a_bad_fingerprint_or_user_or_field_is_refused() {
    let long = "a".repeat(257);
    for bad in [json!({"fingerprint": "SHA256:short"}), json!({"fingerprint": "MD5:aa"}), json!({"user": "-oProxyCommand=x"}), json!({"user": ""}), json!({"password": long}), json!({"extra": 1}), json!({"use_key": "yes"})] {
        assert!(verify(bad.clone()).is_err(), "{bad}");
    }
}

#[test]
fn a_password_is_never_part_of_the_text_of_a_refusal() {
    for bad in [json!({"user": ""}), json!({"fingerprint": "nope"}), json!({"extra": 1})] {
        let error = verify(bad).unwrap_err();
        assert!(!format!("{error} {error:?}").contains("secret"));
    }
}

#[test]
fn a_recheck_names_the_machine_and_carries_only_the_login() {
    let request = VerifyRequest::new(&data(json!({"machine": "office-mini", "password": "secret"}))).unwrap();
    assert_eq!(request.target, RemoteLoginTarget::Stored { machine: "office-mini".into() });
    assert_eq!(request.login, Login::Password("secret".into()));
    assert_eq!(VerifyRequest::new(&data(json!({"machine": "office-mini", "use_key": true}))).unwrap().login, Login::ParentKey);
}

#[test]
fn a_recheck_takes_an_address_or_a_machine_never_both() {
    for bad in [
        json!({"machine": "office-mini", "host": "192.168.100.40"}), json!({"machine": "office-mini", "user": "kurnia"}),
        json!({"machine": "office-mini", "fingerprint": FP}), json!({"machine": "Bad Name", "password": "x"}),
        json!({"machine": "", "password": "x"}), json!({"machine": "office-mini"}),
    ] {
        assert!(VerifyRequest::new(&data(bad.clone())).is_err(), "{bad}");
    }
}

#[test]
fn an_add_request_has_the_login_the_name_and_safe_defaults() {
    let request = add(json!({})).unwrap();
    assert_eq!(request.login.login, Login::ParentKey);
    assert_eq!(request.choices.name, "office-mini");
    assert!(request.choices.install_key);
    assert!(!request.choices.chat);
    assert!(request.choices.box_dir.is_none());
}

#[test]
fn a_screen_choice_is_an_unknown_field_now() {
    assert!(add(json!({"screen": true})).is_err());
}

#[test]
fn the_choices_become_checked_install_options() {
    let request = add(json!({"box": "/opt/x/box", "ssh_dir": "/opt/x/.ssh", "agent_port": 9111, "chat": true, "install_key": false, "ram_reserve_mb": 4096})).unwrap();
    assert!(request.choices.chat);
    assert!(!request.choices.install_key);
    assert_eq!(request.choices.settings.ram_reserve_mb, Some(4096));
    let o = request.choices.options("/Users/kurnia", "apple", "http://192.168.100.40:9102").unwrap();
    assert_eq!((o.box_dir.as_str(), o.ssh_directory.as_str(), o.root_url.as_str()), ("/opt/x/box", "/opt/x/.ssh", "http://192.168.100.40:9102"));
    assert_eq!(add(json!({})).unwrap().choices.options("/Users/kurnia", "apple", "u").unwrap().box_dir, "/Users/kurnia/metaservice-box");
}

#[test]
fn a_bad_name_or_path_or_port_or_field_in_an_add_request_is_refused() {
    for bad in [json!({"name": "Bad Name"}), json!({"name": ""}), json!({"agent_port": 80}), json!({"agent_port": "9101"}), json!({"install_key": "yes"}), json!({"extra": 1}), json!({"password": "x"}), json!({"use_key": false})] {
        assert!(add(bad.clone()).is_err(), "{bad}");
    }
    for bad in [json!({"box": "/a b"}), json!({"box": "relative"}), json!({"box": "/a/../b"}), json!({"ssh_dir": "/a;b"}), json!({"ssh_dir": "~/.ssh"})] {
        assert!(add(bad.clone()).is_err(), "refused at the request: {bad}");
    }
}

#[test]
fn a_plan_request_needs_no_login_and_checks_the_home_folder() {
    let body = json!({"host": "192.168.100.40", "home": "/Users/kurnia", "os": "Darwin", "name": "office-mini"});
    let request = PlanRequest::new(&data(body.clone())).unwrap();
    assert!(request.is_mac);
    assert_eq!(request.home, "/Users/kurnia");
    assert!(!PlanRequest::new(&data(merged(body.clone(), json!({"os": "Linux"})))).unwrap().is_mac);
    for bad in [json!({"home": "relative"}), json!({"home": "/a b"}), json!({"os": "Windows"}), json!({"password": "x"}), json!({"fingerprint": FP})] {
        assert!(PlanRequest::new(&data(merged(body.clone(), bad.clone()))).is_err(), "{bad}");
    }
}

#[test]
fn a_remove_request_needs_a_login_or_a_choice_to_only_forget() {
    assert_eq!(RemoteRemoveRequest::new(&data(json!({"password": "x"}))).unwrap().login, Some(Login::Password("x".into())));
    assert_eq!(RemoteRemoveRequest::new(&data(json!({"use_key": true}))).unwrap().login, Some(Login::ParentKey));
    let forget = RemoteRemoveRequest::new(&data(json!({"forget_only": true}))).unwrap();
    assert!(forget.forget_only);
    assert!(forget.login.is_none());
    for bad in [json!({}), json!({"password": "x", "use_key": true}), json!({"forget_only": true, "password": "x"}), json!({"forget_only": true, "use_key": true}), json!({"host": "x"}), json!({"password": ""})] {
        assert!(RemoteRemoveRequest::new(&data(bad.clone())).is_err(), "{bad}");
    }
}
