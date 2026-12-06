//! `metaservice-cli remote {check,plan,up,status,down}`: Cloudflare REST v4 client
//! with rustls, redirects disabled, incremental `0600` state, rollback on mid-flight
//! failure (exit 3), ingress preservation, and API token scrubbing (`***`).
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const DEFAULT_CF_API_BASE: &str = "https://api.cloudflare.com/client/v4";
pub const DEFAULT_STATE_DIR: &str = "state";
pub const REMOTE_STATE_FILE: &str = "remote-access.json";
pub const CLOUDFLARED_TOKEN_FILE: &str = "cloudflared.token";
pub const DEFAULT_SERVICE_URL: &str = "http://127.0.0.1:9102";
pub const DEFAULT_TUNNEL_NAME: &str = "metaservice-remote";
pub const EXIT_CODE_ROLLED_BACK: i32 = 3;
const HTTP_TIMEOUT_SECS: u64 = 20;
const REDACTED: &str = "***";

#[derive(Debug, Clone)]
pub struct RemoteConfig {
    pub api_base: String,
    pub api_token: String,
    pub account_id: String,
    pub zone_id: String,
    pub hostname: String,
    pub service_url: String,
    pub tunnel_name: String,
    pub state_dir: PathBuf,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct RemoteState {
    pub hostname: String,
    pub account_id: String,
    pub zone_id: String,
    pub tunnel_id: Option<String>,
    pub tunnel_name: String,
    pub dns_record_id: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum RemoteError {
    #[error("{0}")]
    Failed(String),
    #[error("mid-flight failure (rolled back): {0}")]
    RolledBack(String),
}

impl RemoteError {
    pub fn exit_code(&self) -> i32 {
        match self {
            RemoteError::Failed(_) => 1,
            RemoteError::RolledBack(_) => EXIT_CODE_ROLLED_BACK,
        }
    }
}

/// Scrubs every occurrence of `secret` from `text`, replacing it with `***`.
pub fn scrub_secret(text: &str, secret: &str) -> String {
    if secret.is_empty() {
        return text.to_string();
    }
    text.replace(secret, REDACTED)
}

/// Pure ingress merge: preserves all non-conflicting hostname rules (e.g. `join.ruvio.site`),
/// upserts `hostname -> service_url`, and guarantees a single catch-all `http_status:404` last.
pub fn merge_ingress(existing: &[Value], hostname: &str, service_url: &str) -> Vec<Value> {
    let mut rules: Vec<Value> = existing
        .iter()
        .filter(|rule| {
            let h = rule.get("hostname").and_then(Value::as_str);
            matches!(h, Some(name) if name != hostname)
        })
        .cloned()
        .collect();
    rules.push(json!({ "hostname": hostname, "service": service_url }));
    rules.push(json!({ "service": "http_status:404" }));
    rules
}

pub struct CfClient {
    http: reqwest::Client,
    cfg: RemoteConfig,
}

impl CfClient {
    pub fn new(cfg: RemoteConfig) -> Result<Self, RemoteError> {
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(HTTP_TIMEOUT_SECS))
            .build()
            .map_err(|e| RemoteError::Failed(scrub_secret(&e.to_string(), &cfg.api_token)))?;
        Ok(Self { http, cfg })
    }

    fn scrub(&self, msg: impl AsRef<str>) -> String {
        scrub_secret(msg.as_ref(), &self.cfg.api_token)
    }

    async fn request(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> Result<Value, String> {
        let url = format!("{}{path}", self.cfg.api_base.trim_end_matches('/'));
        let mut req = self.http.request(method, &url).bearer_auth(&self.cfg.api_token);
        if let Some(json_body) = body {
            req = req.json(&json_body);
        }
        let resp = req.send().await.map_err(|e| self.scrub(format!("HTTP request failed: {e}")))?;
        let status = resp.status();
        let text = resp.text().await.map_err(|e| self.scrub(format!("HTTP read failed: {e}")))?;
        let parsed: Value = serde_json::from_str(&text)
            .map_err(|e| self.scrub(format!("invalid JSON (HTTP {}): {e}", status.as_u16())))?;
        if !status.is_success() || parsed.get("success").and_then(Value::as_bool) != Some(true) {
            return Err(self.scrub(format!("Cloudflare API error (HTTP {}): {}", status.as_u16(), text)));
        }
        Ok(parsed.get("result").cloned().unwrap_or(Value::Null))
    }

    /// Verifies token via `/user/tokens/verify`, falling back to `/accounts/{id}/tokens/verify`.
    pub async fn verify_token(&self) -> Result<String, RemoteError> {
        if self.request(reqwest::Method::GET, "/user/tokens/verify", None).await.is_ok() {
            return Ok("user".to_string());
        }
        let acct_path = format!("/accounts/{}/tokens/verify", self.cfg.account_id);
        self.request(reqwest::Method::GET, &acct_path, None)
            .await
            .map_err(RemoteError::Failed)?;
        Ok("account".to_string())
    }

    pub async fn check(&self) -> Result<String, RemoteError> {
        let kind = self.verify_token().await?;
        let zone_path = format!("/zones/{}", self.cfg.zone_id);
        self.request(reqwest::Method::GET, &zone_path, None)
            .await
            .map_err(RemoteError::Failed)?;
        Ok(format!("token ok ({kind}), zone ok"))
    }

    pub fn plan(&self) -> String {
        format!(
            "plan:\n  1. create/reuse tunnel '{}' in account {}\n  2. configure ingress {} -> {} (preserving other rules)\n  3. create CNAME {} -> <tunnel>.cfargotunnel.com in zone {}\n  4. write {} and {} (mode 0600)",
            self.cfg.tunnel_name,
            self.cfg.account_id,
            self.cfg.hostname,
            self.cfg.service_url,
            self.cfg.hostname,
            self.cfg.zone_id,
            self.state_path().display(),
            self.token_path().display(),
        )
    }

    pub async fn up(&self) -> Result<RemoteState, RemoteError> {
        let mut state = load_state(&self.state_path()).unwrap_or_else(|| RemoteState {
            hostname: self.cfg.hostname.clone(),
            account_id: self.cfg.account_id.clone(),
            zone_id: self.cfg.zone_id.clone(),
            tunnel_id: None,
            tunnel_name: self.cfg.tunnel_name.clone(),
            dns_record_id: None,
        });

        let created_tunnel = state.tunnel_id.is_none();
        let tunnel_id = match &state.tunnel_id {
            Some(id) => id.clone(),
            None => {
                let id = self.create_tunnel().await.map_err(RemoteError::Failed)?;
                state.tunnel_id = Some(id.clone());
                save_state(&self.state_path(), &state).map_err(RemoteError::Failed)?;
                id
            }
        };

        if let Err(err) = self.configure_ingress(&tunnel_id).await {
            self.rollback(&mut state, created_tunnel, false).await;
            return Err(RemoteError::RolledBack(err));
        }

        let created_dns = state.dns_record_id.is_none();
        if created_dns {
            match self.create_dns_record(&tunnel_id).await {
                Ok(record_id) => {
                    state.dns_record_id = Some(record_id);
                    if let Err(err) = save_state(&self.state_path(), &state) {
                        self.rollback(&mut state, created_tunnel, true).await;
                        return Err(RemoteError::RolledBack(err));
                    }
                }
                Err(err) => {
                    self.rollback(&mut state, created_tunnel, false).await;
                    return Err(RemoteError::RolledBack(err));
                }
            }
        }

        match self.fetch_tunnel_token(&tunnel_id).await {
            Ok(token) => {
                if let Err(err) = write_private_file(&self.token_path(), token.as_bytes()) {
                    self.rollback(&mut state, created_tunnel, created_dns).await;
                    return Err(RemoteError::RolledBack(err));
                }
            }
            Err(err) => {
                self.rollback(&mut state, created_tunnel, created_dns).await;
                return Err(RemoteError::RolledBack(err));
            }
        }

        Ok(state)
    }

    pub async fn status(&self) -> Result<Value, RemoteError> {
        let Some(state) = load_state(&self.state_path()) else {
            return Ok(json!({ "configured": false }));
        };
        let tunnel_status = match &state.tunnel_id {
            Some(id) => {
                let path = format!("/accounts/{}/cfd_tunnel/{id}", state.account_id);
                self.request(reqwest::Method::GET, &path, None).await.ok()
            }
            None => None,
        };
        Ok(json!({
            "configured": true,
            "hostname": state.hostname,
            "tunnel_id": state.tunnel_id,
            "dns_record_id": state.dns_record_id,
            "tunnel": tunnel_status,
        }))
    }

    pub async fn down(&self) -> Result<(), RemoteError> {
        let Some(state) = load_state(&self.state_path()) else {
            return Ok(());
        };
        if let Some(rec_id) = &state.dns_record_id {
            let path = format!("/zones/{}/dns_records/{rec_id}", state.zone_id);
            let _ = self.request(reqwest::Method::DELETE, &path, None).await;
        }
        if let Some(tunnel_id) = &state.tunnel_id {
            let path = format!("/accounts/{}/cfd_tunnel/{tunnel_id}", state.account_id);
            let _ = self.request(reqwest::Method::DELETE, &path, None).await;
        }
        let _ = fs::remove_file(self.token_path());
        let _ = fs::remove_file(self.state_path());
        Ok(())
    }

    async fn create_tunnel(&self) -> Result<String, String> {
        let path = format!("/accounts/{}/cfd_tunnel", self.cfg.account_id);
        let body = json!({ "name": self.cfg.tunnel_name, "config_src": "cloudflare" });
        let res = self.request(reqwest::Method::POST, &path, Some(body)).await?;
        res.get("id")
            .and_then(Value::as_str)
            .map(String::from)
            .ok_or_else(|| "Cloudflare create tunnel response missing id".to_string())
    }

    async fn configure_ingress(&self, tunnel_id: &str) -> Result<(), String> {
        let path = format!("/accounts/{}/cfd_tunnel/{tunnel_id}/configurations", self.cfg.account_id);
        let existing_rules = self
            .request(reqwest::Method::GET, &path, None)
            .await
            .ok()
            .and_then(|r| r.get("config").and_then(|c| c.get("ingress")).and_then(Value::as_array).cloned())
            .unwrap_or_default();
        let merged = merge_ingress(&existing_rules, &self.cfg.hostname, &self.cfg.service_url);
        let body = json!({ "config": { "ingress": merged } });
        self.request(reqwest::Method::PUT, &path, Some(body)).await?;
        Ok(())
    }

    async fn create_dns_record(&self, tunnel_id: &str) -> Result<String, String> {
        let path = format!("/zones/{}/dns_records", self.cfg.zone_id);
        let body = json!({
            "type": "CNAME",
            "name": self.cfg.hostname,
            "content": format!("{tunnel_id}.cfargotunnel.com"),
            "proxied": true,
        });
        let res = self.request(reqwest::Method::POST, &path, Some(body)).await?;
        res.get("id")
            .and_then(Value::as_str)
            .map(String::from)
            .ok_or_else(|| "Cloudflare DNS create response missing id".to_string())
    }

    async fn fetch_tunnel_token(&self, tunnel_id: &str) -> Result<String, String> {
        let path = format!("/accounts/{}/cfd_tunnel/{tunnel_id}/token", self.cfg.account_id);
        let res = self.request(reqwest::Method::GET, &path, None).await?;
        res.as_str()
            .map(String::from)
            .ok_or_else(|| "Cloudflare tunnel token response was not a string".to_string())
    }

    async fn rollback(&self, state: &mut RemoteState, delete_tunnel: bool, delete_dns: bool) {
        if delete_dns {
            if let Some(rec_id) = state.dns_record_id.take() {
                let path = format!("/zones/{}/dns_records/{rec_id}", state.zone_id);
                let _ = self.request(reqwest::Method::DELETE, &path, None).await;
            }
        }
        if delete_tunnel {
            if let Some(tunnel_id) = state.tunnel_id.take() {
                let path = format!("/accounts/{}/cfd_tunnel/{tunnel_id}", state.account_id);
                let _ = self.request(reqwest::Method::DELETE, &path, None).await;
            }
        }
        if state.tunnel_id.is_none() && state.dns_record_id.is_none() {
            let _ = fs::remove_file(self.state_path());
        } else {
            let _ = save_state(&self.state_path(), state);
        }
    }

    fn state_path(&self) -> PathBuf {
        self.cfg.state_dir.join(REMOTE_STATE_FILE)
    }

    fn token_path(&self) -> PathBuf {
        self.cfg.state_dir.join(CLOUDFLARED_TOKEN_FILE)
    }
}

pub fn load_state(path: &Path) -> Option<RemoteState> {
    let text = fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

pub fn save_state(path: &Path, state: &RemoteState) -> Result<(), String> {
    let json = serde_json::to_string_pretty(state).map_err(|e| format!("serialize state: {e}"))?;
    write_private_file(path, json.as_bytes())
}

pub fn write_private_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)
            .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
        file.write_all(bytes).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
        return Ok(());
    }
    #[cfg(not(unix))]
    {
        fs::write(path, bytes).map_err(|e| format!("cannot write {}: {e}", path.display()))
    }
}
