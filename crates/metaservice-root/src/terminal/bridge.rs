//! Bidirectional WebSocket bridge between the browser and a machine's helper.

use super::frames::{CloseReason, HelperRefusal, TerminalFrames, MAX_INPUT_BYTES};
use super::sessions::TerminalSessions;
use super::tickets::ConsoleKey;
use crate::agent_client::{AgentCall, AgentClient, TunnelRoutes};
use axum::extract::ws::{CloseFrame as AxumCloseFrame, Message as AxumMsg, WebSocket};
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use ms_core::Clock;
use std::borrow::Cow;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::header::{HeaderValue, AUTHORIZATION};
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::{Error as WsError, Message as TungMsg};
use tokio_tungstenite::{connect_async_with_config, MaybeTlsStream, WebSocketStream};

pub const SOCKET_FRAME_BYTES: usize = 2 * MAX_INPUT_BYTES;
pub const HELPER_OUTPUT_BYTES: usize = 1 << 20;
pub const HOST_WORKLOAD_ID: &str = "host";
const WATCH_INTERVAL: Duration = Duration::from_secs(1);

type HelperStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

pub struct TerminalBridge {
    sessions: Arc<TerminalSessions>,
    clock: Arc<dyn Clock>,
    client: AgentClient,
    tunnels: Arc<dyn TunnelRoutes>,
}

impl TerminalBridge {
    pub fn new(
        sessions: Arc<TerminalSessions>,
        clock: Arc<dyn Clock>,
        client: AgentClient,
        tunnels: Arc<dyn TunnelRoutes>,
    ) -> Self {
        Self { sessions, clock, client, tunnels }
    }

    pub fn helper_path(key: &ConsoleKey) -> String {
        if key.workload == HOST_WORKLOAD_ID {
            return "/v1/host-terminal".to_owned();
        }
        format!("/v1/workloads/{}/terminal", key.workload)
    }

    pub async fn close_browser(socket: &mut SplitSink<WebSocket, AxumMsg>, reason: &CloseReason) {
        let frame = AxumCloseFrame { code: reason.code, reason: Cow::Borrowed(reason.text) };
        let _ = socket.send(AxumMsg::Close(Some(frame))).await;
    }

    pub async fn run(&self, key: &ConsoleKey, browser: WebSocket) -> CloseReason {
        let (mut browser_tx, browser_rx) = browser.split();
        let helper = match self.connect_helper(key).await {
            Ok(stream) => stream,
            Err(reason) => {
                Self::close_browser(&mut browser_tx, &reason).await;
                return reason;
            }
        };
        let (mut helper_tx, helper_rx) = helper.split();
        let reason = tokio::select! {
            r = self.from_browser(key, browser_rx, &mut helper_tx) => r,
            r = self.from_helper(key, helper_rx, &mut browser_tx) => r,
            r = self.watch(key) => r,
        };
        Self::close_browser(&mut browser_tx, &reason).await;
        let _ = helper_tx.send(TungMsg::Close(None)).await;
        reason
    }

    async fn connect_helper(&self, key: &ConsoleKey) -> Result<HelperStream, CloseReason> {
        let path = Self::helper_path(key);
        let (url, token) = self
            .client
            .target(&key.machine, "ws", &path)
            .map_err(|_| CloseReason::MACHINE_OFFLINE)?;
        let mut request = url.into_client_request().map_err(|_| CloseReason::MACHINE_OFFLINE)?;
        let auth = HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|_| CloseReason::MACHINE_OFFLINE)?;
        request.headers_mut().insert(AUTHORIZATION, auth);
        let mut config = WebSocketConfig::default();
        config.max_frame_size = Some(HELPER_OUTPUT_BYTES);
        config.max_message_size = Some(HELPER_OUTPUT_BYTES);
        match connect_async_with_config(request, Some(config), false).await {
            Ok((stream, _)) => Ok(stream),
            Err(WsError::Http(_)) => Err(self.refusal_reason(key).await),
            Err(_) => Err(CloseReason::MACHINE_OFFLINE),
        }
    }

    /// Plain HTTP GET fallback when the helper refuses the WebSocket upgrade.
    async fn refusal_reason(&self, key: &ConsoleKey) -> CloseReason {
        let path = Self::helper_path(key);
        let Ok(reply) = self.client.call(&key.machine, "GET", &path, AgentCall::default()).await else {
            return CloseReason::VM_UNAVAILABLE;
        };
        let code = reply
            .json
            .as_ref()
            .and_then(|v| v.get("error"))
            .and_then(|e| e.get("code"))
            .and_then(|c| c.as_str());
        HelperRefusal::reason(code)
    }

    async fn from_browser(
        &self,
        key: &ConsoleKey,
        mut browser_rx: SplitStream<WebSocket>,
        helper_tx: &mut SplitSink<HelperStream, TungMsg>,
    ) -> CloseReason {
        while let Some(item) = browser_rx.next().await {
            let Ok(msg) = item else {
                return CloseReason::BAD_FRAME;
            };
            match msg {
                AxumMsg::Binary(bytes) => {
                    if let Some(refusal) = TerminalFrames::check_input(bytes.len()) {
                        return refusal;
                    }
                    self.sessions.touch(key, self.clock.now_secs());
                    if helper_tx.send(TungMsg::Binary(bytes)).await.is_err() {
                        return CloseReason::MACHINE_OFFLINE;
                    }
                }
                AxumMsg::Text(text) => {
                    if let Some(refusal) = TerminalFrames::check_resize(&text) {
                        return refusal;
                    }
                    self.sessions.touch(key, self.clock.now_secs());
                    if helper_tx.send(TungMsg::Text(text)).await.is_err() {
                        return CloseReason::MACHINE_OFFLINE;
                    }
                }
                AxumMsg::Close(_) => return CloseReason::BROWSER_LEFT,
                AxumMsg::Ping(_) | AxumMsg::Pong(_) => {}
            }
        }
        CloseReason::BROWSER_LEFT
    }

    async fn from_helper(
        &self,
        key: &ConsoleKey,
        mut helper_rx: SplitStream<HelperStream>,
        browser_tx: &mut SplitSink<WebSocket, AxumMsg>,
    ) -> CloseReason {
        while let Some(item) = helper_rx.next().await {
            let Ok(msg) = item else {
                return CloseReason::MACHINE_OFFLINE;
            };
            if let TungMsg::Binary(bytes) = msg {
                self.sessions.touch(key, self.clock.now_secs());
                if browser_tx.send(AxumMsg::Binary(bytes)).await.is_err() {
                    return CloseReason::BROWSER_LEFT;
                }
            }
        }
        if matches!(self.tunnels.route(&key.machine), Some(None)) {
            return CloseReason::MACHINE_OFFLINE;
        }
        CloseReason::SHELL_ENDED
    }

    async fn watch(&self, key: &ConsoleKey) -> CloseReason {
        loop {
            if let Some(reason) = self.sessions.end_reason(key, self.clock.now_secs()) {
                return reason;
            }
            tokio::time::sleep(WATCH_INTERVAL).await;
        }
    }
}
