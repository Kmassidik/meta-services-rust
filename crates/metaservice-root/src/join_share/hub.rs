//! The parent's only way to the join-share hub's admin listener (`JoinShare/JoinShareHub.swift`):
//! reads `JOIN_SHARE_ADMIN_KEY_FILE` per call, sends `X-Admin-Key`, no redirects, short timeout.

use reqwest::redirect::Policy;
use root_core::JoinShareRules;
use std::time::Duration;

pub const KEY_HEADER: &str = "X-Admin-Key";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JoinShareFailure {
    NotConfigured,
    Unreachable,
}

#[derive(Debug, Clone)]
pub struct JoinShareReply {
    pub status: u16,
    pub body: Vec<u8>,
}

#[derive(Clone)]
pub struct JoinShareHub {
    admin_url: Option<String>,
    admin_key_file: Option<String>,
    http: reqwest::Client,
}

impl JoinShareHub {
    pub fn new(admin_url: Option<String>, admin_key_file: Option<String>) -> Self {
        let http = reqwest::Client::builder()
            .redirect(Policy::none())
            .no_proxy()
            .timeout(Duration::from_secs(JoinShareRules::TIMEOUT_SECONDS))
            .build()
            .unwrap_or_default();
        Self { admin_url, admin_key_file, http }
    }

    pub fn is_configured(&self) -> bool {
        self.admin_url.is_some()
    }

    /// Calls the hub. Reads the key file on every call; never logs or returns the key.
    pub async fn send(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
    ) -> Result<JoinShareReply, JoinShareFailure> {
        let (Some(base), Some(key_file)) = (&self.admin_url, &self.admin_key_file) else {
            return Err(JoinShareFailure::NotConfigured);
        };
        let text = tokio::fs::read_to_string(key_file)
            .await
            .map_err(|_| JoinShareFailure::Unreachable)?;
        let key = JoinShareRules::admin_key(&text).ok_or(JoinShareFailure::Unreachable)?;
        let verb = reqwest::Method::from_bytes(method.as_bytes()).map_err(|_| JoinShareFailure::Unreachable)?;
        let url = format!("{base}{path}");
        let mut req = self.http.request(verb, url).header(KEY_HEADER, &key);
        if let Some(bytes) = body.filter(|b| !b.is_empty()) {
            req = req.header("Content-Type", "application/json").body(bytes.to_vec());
        }
        let resp = req.send().await.map_err(|_| JoinShareFailure::Unreachable)?;
        let status = resp.status().as_u16();
        let data = resp.bytes().await.map_err(|_| JoinShareFailure::Unreachable)?.to_vec();
        if !JoinShareRules::is_passable_reply(&data, &key) {
            return Err(JoinShareFailure::Unreachable);
        }
        Ok(JoinShareReply { status, body: data })
    }

    pub async fn is_reachable(&self) -> bool {
        self.send("GET", "/admin/supported", None)
            .await
            .is_ok_and(|reply| reply.status == 200)
    }
}
