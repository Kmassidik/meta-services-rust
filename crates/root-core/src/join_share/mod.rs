//! Route allow-list, body/reply guards, and admin URL rules for the Share-a-PC (`join-share`) proxy.

use serde_json::Value;
use url::Url;

/// Mapped upstream Join-Share hub admin call and optional audit action/target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoinShareCall {
    pub method: String,
    pub hub_path: String,
    pub audit_action: Option<String>,
    pub audit_target: Option<String>,
}

impl JoinShareCall {
    pub fn new(
        method: impl Into<String>,
        hub_path: impl Into<String>,
        audit_action: Option<String>,
        audit_target: Option<String>,
    ) -> Self {
        Self {
            method: method.into(),
            hub_path: hub_path.into(),
            audit_action,
            audit_target,
        }
    }
}

/// Matched panel `/api/join-share/...` route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JoinShareMatch {
    Status,
    Hub(JoinShareCall),
}

/// Pure proxy rules for `/api/join-share/...`.
pub struct JoinShareRules;

impl JoinShareRules {
    pub const MAX_BODY_BYTES: usize = 16 * 1024;
    pub const TIMEOUT_SECONDS: u64 = 10;
    pub const MAX_REPLY_BYTES: usize = 256 * 1024;
    pub const MAX_NAME_CHARACTERS: usize = 64;
    pub const PANEL_PREFIX: [&'static str; 3] = ["", "api", "join-share"];

    pub fn is_valid_name(text: &str) -> bool {
        if text.is_empty() || text.len() > Self::MAX_NAME_CHARACTERS || text == "." || text == ".."
        {
            return false;
        }
        text.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    }

    pub fn match_route(method: &str, path: &str) -> Option<JoinShareMatch> {
        let parts: Vec<&str> = path.split('/').collect();
        if parts.len() <= Self::PANEL_PREFIX.len() || parts[..3] != Self::PANEL_PREFIX {
            return None;
        }
        let rest = &parts[3..];
        match (method, rest) {
            ("GET", ["status"]) => Some(JoinShareMatch::Status),
            ("GET", [name @ ("supported" | "pending" | "peers")]) => Some(JoinShareMatch::Hub(
                JoinShareCall::new("GET", format!("/admin/{name}"), None, None),
            )),
            ("POST", ["links"]) => Some(JoinShareMatch::Hub(JoinShareCall::new(
                "POST",
                "/admin/links",
                Some("join_share.link".to_string()),
                None,
            ))),
            ("POST", ["pending", id, action @ ("approve" | "refuse")])
                if Self::is_valid_name(id) =>
            {
                Some(JoinShareMatch::Hub(JoinShareCall::new(
                    "POST",
                    format!("/admin/pending/{id}/{action}"),
                    Some(format!("join_share.{action}")),
                    Some((*id).to_string()),
                )))
            }
            ("DELETE", ["peers", peer]) if Self::is_valid_name(peer) => {
                Some(JoinShareMatch::Hub(JoinShareCall::new(
                    "DELETE",
                    format!("/admin/peers/{peer}"),
                    Some("join_share.remove".to_string()),
                    Some((*peer).to_string()),
                )))
            }
            _ => None,
        }
    }

    pub fn link_target(body: &[u8]) -> String {
        let Some(obj) = serde_json::from_slice::<Value>(body)
            .ok()
            .and_then(|v| v.as_object().cloned())
        else {
            return "link".to_string();
        };
        let Some(os) = obj.get("os").and_then(|v| v.as_str()) else {
            return "link".to_string();
        };
        let Some(cpu) = obj.get("cpu").and_then(|v| v.as_str()) else {
            return "link".to_string();
        };
        if !Self::is_valid_name(os) || !Self::is_valid_name(cpu) {
            return "link".to_string();
        }
        format!("{os}/{cpu}")
    }

    pub fn is_forwardable_body(body: &[u8]) -> bool {
        if body.is_empty() {
            return true;
        }
        body.len() <= Self::MAX_BODY_BYTES
            && serde_json::from_slice::<Value>(body)
                .ok()
                .is_some_and(|v| v.is_object())
    }

    pub fn is_acceptable_admin_url(text: &str) -> bool {
        if text.is_empty()
            || text.contains(['?', '#', '@'])
            || text.bytes().any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
        {
            return false;
        }
        let Ok(url) = Url::parse(text) else {
            return false;
        };
        let scheme = url.scheme();
        if scheme != "http" && scheme != "https" {
            return false;
        }
        let Some(host) = url.host_str() else {
            return false;
        };
        if host.is_empty() || !url.username().is_empty() || url.password().is_some() {
            return false;
        }
        if !matches!(url.path(), "" | "/") {
            return false;
        }
        scheme == "https" || matches!(host, "127.0.0.1" | "localhost" | "::1" | "[::1]")
    }

    pub fn admin_key(file_text: &str) -> Option<String> {
        let trimmed = file_text.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    }

    pub fn is_passable_reply(body: &[u8], key: &str) -> bool {
        if body.len() > Self::MAX_REPLY_BYTES {
            return false;
        }
        if !body.is_empty() && serde_json::from_slice::<Value>(body).is_err() {
            return false;
        }
        !String::from_utf8_lossy(body).contains(key)
    }
}

#[cfg(test)]
#[path = "join_share_tests.rs"]
mod tests;
