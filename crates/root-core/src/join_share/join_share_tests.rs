use super::*;

fn hub(method: &str, path: &str) -> Option<JoinShareCall> {
    match JoinShareRules::match_route(method, path) {
        Some(JoinShareMatch::Hub(call)) => Some(call),
        _ => None,
    }
}

#[test]
fn allow_list_routes_and_audit_actions() {
    assert_eq!(
        JoinShareRules::match_route("GET", "/api/join-share/status"),
        Some(JoinShareMatch::Status)
    );
    assert_eq!(
        hub("GET", "/api/join-share/supported").unwrap().hub_path,
        "/admin/supported"
    );
    assert_eq!(
        hub("GET", "/api/join-share/pending").unwrap().hub_path,
        "/admin/pending"
    );
    assert_eq!(
        hub("GET", "/api/join-share/peers").unwrap().hub_path,
        "/admin/peers"
    );
    assert_eq!(
        hub("POST", "/api/join-share/links").unwrap().audit_action.as_deref(),
        Some("join_share.link")
    );
    let approve = hub("POST", "/api/join-share/pending/abc-1/approve").unwrap();
    assert_eq!(approve.hub_path, "/admin/pending/abc-1/approve");
    assert_eq!(approve.audit_action.as_deref(), Some("join_share.approve"));
    assert_eq!(approve.audit_target.as_deref(), Some("abc-1"));

    let remove = hub("DELETE", "/api/join-share/peers/my-mac.local").unwrap();
    assert_eq!(remove.hub_path, "/admin/peers/my-mac.local");
    assert_eq!(remove.audit_action.as_deref(), Some("join_share.remove"));
    assert_eq!(remove.audit_target.as_deref(), Some("my-mac.local"));
}

#[test]
fn disallowed_methods_paths_and_names_rejected() {
    for (method, path) in [
        ("POST", "/api/join-share/status"),
        ("PUT", "/api/join-share/links"),
        ("GET", "/api/join-share/links"),
        ("POST", "/api/join-share/pending/p1/delete"),
        ("GET", "/api/join-share"),
        ("GET", "/api/join-share/"),
        ("GET", "/api/join-share/peers/"),
        ("get", "/api/join-share/peers"),
        ("DELETE", "/api/join-share/peers/.."),
        ("DELETE", "/api/join-share/peers/."),
        ("DELETE", "/api/join-share/peers/a%2Fb"),
        ("DELETE", "/api/join-share/peers/a/b"),
    ] {
        assert_eq!(JoinShareRules::match_route(method, path), None, "{method} {path}");
    }

    for good in ["a", "My_Mac-1.local", &"z".repeat(64), "0", "..a", "a.."] {
        assert!(JoinShareRules::is_valid_name(good), "{good}");
    }
    for bad in ["", ".", "..", &"z".repeat(65), "a/b", "a b", "a\n", "ü"] {
        assert!(!JoinShareRules::is_valid_name(bad), "{bad}");
    }
}

#[test]
fn bodies_admin_urls_key_trimming_and_replies_checked() {
    assert!(JoinShareRules::is_forwardable_body(b""));
    assert!(JoinShareRules::is_forwardable_body(br#"{"code":"123456","name":"box"}"#));
    for bad in ["[1]", "\"x\"", "42", "not json", "{"] {
        assert!(!JoinShareRules::is_forwardable_body(bad.as_bytes()), "{bad}");
    }
    let big = format!("{{\"x\":\"{}\"}}", "a".repeat(JoinShareRules::MAX_BODY_BYTES));
    assert!(!JoinShareRules::is_forwardable_body(big.as_bytes()));

    assert_eq!(
        JoinShareRules::link_target(br#"{"os":"mac","cpu":"arm64","extra":"secret"}"#),
        "mac/arm64"
    );
    for bad in ["", "{}", r#"{"os":"mac"}"#, r#"{"os":"../x","cpu":"a"}"#, "nope"] {
        assert_eq!(JoinShareRules::link_target(bad.as_bytes()), "link", "{bad}");
    }

    for good in [
        "http://127.0.0.1:9111",
        "http://localhost:9111/",
        "https://hub.example.com",
        "https://hub.example.com:9111",
    ] {
        assert!(JoinShareRules::is_acceptable_admin_url(good), "{good}");
    }
    for bad in [
        "",
        "nonsense",
        "ftp://127.0.0.1",
        "http://hub.example.com",
        "http://10.0.0.5:9111",
        "https://u:p@hub.example.com",
        "https://hub.example.com/admin",
        "https://hub.example.com?x=1",
        "https://hub.example.com#k",
        "file:///etc/passwd",
    ] {
        assert!(!JoinShareRules::is_acceptable_admin_url(bad), "{bad}");
    }

    assert_eq!(JoinShareRules::admin_key("abc123\n").as_deref(), Some("abc123"));
    assert_eq!(JoinShareRules::admin_key(" \n"), None);
    assert_eq!(JoinShareRules::admin_key(""), None);

    assert!(JoinShareRules::is_passable_reply(
        br#"{"error":"wrong_code","tries_left":2}"#,
        "k3y"
    ));
    assert!(JoinShareRules::is_passable_reply(b"", "k3y"));
    assert!(!JoinShareRules::is_passable_reply(b"<html>", "k3y"));
    assert!(!JoinShareRules::is_passable_reply(br#"{"echo":"k3y"}"#, "k3y"));
    assert!(!JoinShareRules::is_passable_reply(
        &vec![b' '; JoinShareRules::MAX_REPLY_BYTES + 1],
        "k3y"
    ));
}
