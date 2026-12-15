//! How the Parent talks to a helper (`Root/Machines/AgentClient.swift`): loopback and private
//! addresses only, the machine's own command token, no redirects, capped replies.

use ms_core::SecretBox;
use reqwest::redirect::Policy;
use root_core::IPv4;
use root_store::{AgentEndpoint, MachineStore};
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(15);
/// The most a reply may carry unless a call asks for more.
pub const MAX_REPLY_BYTES: usize = 256 * 1024;
const TUNNEL_HOST: &str = "127.0.0.1";
const COMMAND_ID_HEADER: &str = "X-Command-Id";

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AgentCallFailure {
    #[error("machine never reported")]
    NeverHeardFrom,
    #[error("address not allowed")]
    NotAllowedAddress,
    #[error("machine unreachable")]
    Unreachable,
}

/// Tunnel lookup: `None` = no tunnel (call direct), `Some(None)` = tunnel expected but down,
/// `Some(Some(port))` = tunnel open on `127.0.0.1:port`.
pub trait TunnelRoutes: Send + Sync {
    fn route(&self, machine: &str) -> Option<Option<u16>>;
}

/// No machine is tunneled.
pub struct NoTunnels;

impl TunnelRoutes for NoTunnels {
    fn route(&self, _machine: &str) -> Option<Option<u16>> {
        None
    }
}

#[derive(Debug, Clone)]
pub struct AgentReply {
    pub status: u16,
    pub json: Option<Value>,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Default)]
pub struct AgentCall {
    pub body: Option<Value>,
    pub command_id: Option<String>,
    pub timeout: Option<Duration>,
    pub max_bytes: Option<usize>,
}

#[derive(Clone)]
pub struct AgentClient {
    machines: MachineStore,
    secrets: Arc<SecretBox>,
    tunnels: Arc<dyn TunnelRoutes>,
    http: reqwest::Client,
}

/// A tunnel is the only way to a tunneled machine; otherwise the reported address is used.
pub fn address_of(
    endpoint: &AgentEndpoint,
    route: Option<Option<u16>>,
) -> Result<(String, i64), AgentCallFailure> {
    match route {
        None => Ok((endpoint.ip.clone(), endpoint.port)),
        Some(None) => Err(AgentCallFailure::Unreachable),
        Some(Some(port)) => Ok((TUNNEL_HOST.to_owned(), i64::from(port))),
    }
}

impl AgentClient {
    pub fn new(machines: MachineStore, secrets: Arc<SecretBox>, tunnels: Arc<dyn TunnelRoutes>) -> Self {
        let http = reqwest::Client::builder()
            .redirect(Policy::none())
            .no_proxy()
            .timeout(DEFAULT_TIMEOUT)
            .build()
            .unwrap_or_default();
        Self { machines, secrets, tunnels, http }
    }

    /// Where to reach a machine's helper and the token proving who asks.
    pub fn target(&self, machine: &str, scheme: &str, path: &str) -> Result<(String, String), AgentCallFailure> {
        // A machine whose helper never sent a heartbeat has no recorded endpoint,
        // but if a tunnel is open to it the calls can still go through.
        if let Some(Some(port)) = self.tunnels.route(machine) {
            if let Some(token) = self.tunnel_token(machine)? {
                return Ok((format!("{scheme}://127.0.0.1:{port}{path}"), token));
            }
        }
        let endpoint = self
            .machines
            .endpoint(machine)
            .ok()
            .flatten()
            .ok_or(AgentCallFailure::NeverHeardFrom)?;
        let (host, port) = address_of(&endpoint, self.tunnels.route(machine))?;
        if !IPv4::is_loopback_or_private(&host) {
            return Err(AgentCallFailure::NotAllowedAddress);
        }
        let token = self
            .secrets
            .open(&endpoint.sealed_command_token)
            .map_err(|_| AgentCallFailure::Unreachable)?;
        Ok((format!("{scheme}://{host}:{port}{path}"), token))
    }

    /// The command token for a machine row that has no recorded endpoint yet.
    fn tunnel_token(&self, machine: &str) -> Result<Option<String>, AgentCallFailure> {
        let sealed = self
            .machines
            .command_token(machine)
            .map_err(|_| AgentCallFailure::Unreachable)?;
        let Some(sealed) = sealed else { return Ok(None) };
        self.secrets
            .open(&sealed)
            .map(Some)
            .map_err(|_| AgentCallFailure::Unreachable)
    }

    pub async fn call(
        &self,
        machine: &str,
        method: &str,
        path: &str,
        options: AgentCall,
    ) -> Result<AgentReply, AgentCallFailure> {
        let (url, token) = self.target(machine, "http", path)?;
        let verb = reqwest::Method::from_bytes(method.as_bytes()).map_err(|_| AgentCallFailure::Unreachable)?;
        let mut request = self
            .http
            .request(verb, url)
            .bearer_auth(token)
            .timeout(options.timeout.unwrap_or(DEFAULT_TIMEOUT));
        if let Some(id) = &options.command_id {
            request = request.header(COMMAND_ID_HEADER, id);
        }
        if let Some(body) = &options.body {
            request = request.json(body);
        }
        let mut response = request.send().await.map_err(|_| AgentCallFailure::Unreachable)?;
        let status = response.status().as_u16();
        let cap = options.max_bytes.unwrap_or(MAX_REPLY_BYTES);
        let mut data = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| AgentCallFailure::Unreachable)? {
            data.extend_from_slice(&chunk);
            if data.len() > cap {
                return Err(AgentCallFailure::Unreachable);
            }
        }
        let json = serde_json::from_slice::<Value>(&data).ok();
        Ok(AgentReply { status, json, data })
    }
}

#[cfg(test)]
#[path = "agent_client_tests.rs"]
mod tests;
