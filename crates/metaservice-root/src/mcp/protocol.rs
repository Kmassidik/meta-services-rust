//! MCP JSON-RPC 2.0 protocol rules, version negotiation, Origin check, and tool result shaping.

use serde_json::{json, Map, Value};
use url::Url;

pub const SUPPORTED_VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];
pub const NEWEST_VERSION: &str = SUPPORTED_VERSIONS[0];
pub const FALLBACK_VERSION: &str = "2025-03-26";
pub const SERVER_NAME: &str = "metaservice";
pub const SERVER_VERSION: &str = "1.0.0";
pub const MAX_BODY_BYTES: usize = 64 * 1024;
pub const REQUESTS_PER_MINUTE: usize = 60;
pub const CREATES_PER_MINUTE: usize = 10;

pub const RPC_PARSE_ERROR: i64 = -32700;
pub const RPC_INVALID_REQUEST: i64 = -32600;
pub const RPC_METHOD_NOT_FOUND: i64 = -32601;
pub const RPC_INVALID_PARAMS: i64 = -32602;
const JSONRPC_VERSION: &str = "2.0";

#[derive(Debug, Clone)]
pub struct McpRpcCall {
    pub id: Value,
    pub method: String,
    pub params: Value,
}

#[derive(Debug, Clone)]
pub enum McpRpcMessage {
    Request(McpRpcCall),
    Notification,
    Invalid {
        id: Value,
        code: i64,
        message: String,
    },
}

/// Returns the client's requested version when supported, otherwise the newest supported version.
pub fn negotiate_version(requested: Option<&str>) -> &'static str {
    let Some(req) = requested else {
        return NEWEST_VERSION;
    };
    SUPPORTED_VERSIONS
        .iter()
        .copied()
        .find(|v| *v == req)
        .unwrap_or(NEWEST_VERSION)
}

/// `structuredContent` was introduced in `2025-06-18`.
pub fn supports_structured_content(version: &str) -> bool {
    version >= NEWEST_VERSION
}

/// Absent Origin is a normal MCP client. Present Origin must match the panel's host and port.
pub fn origin_allowed(origin: Option<&str>, public_url: &str) -> bool {
    let Some(raw) = origin else {
        return true;
    };
    let Ok(given) = Url::parse(raw) else {
        return false;
    };
    let Ok(wanted) = Url::parse(public_url) else {
        return false;
    };
    let Some(given_host) = given.host_str() else {
        return false;
    };
    let Some(wanted_host) = wanted.host_str() else {
        return false;
    };
    given_host.eq_ignore_ascii_case(wanted_host)
        && given.port_or_known_default() == wanted.port_or_known_default()
}

/// Parses a single JSON-RPC 2.0 message. Batches (JSON arrays) are rejected with `-32600`.
pub fn parse_rpc(body: &[u8]) -> McpRpcMessage {
    let Ok(value) = serde_json::from_slice::<Value>(body) else {
        return McpRpcMessage::Invalid {
            id: Value::Null,
            code: RPC_PARSE_ERROR,
            message: "invalid JSON".to_string(),
        };
    };
    if value.is_array() {
        return McpRpcMessage::Invalid {
            id: Value::Null,
            code: RPC_INVALID_REQUEST,
            message: "batches are not supported".to_string(),
        };
    }
    let Some(obj) = value.as_object() else {
        return McpRpcMessage::Invalid {
            id: Value::Null,
            code: RPC_INVALID_REQUEST,
            message: "expected a single JSON-RPC request object".to_string(),
        };
    };
    parse_rpc_object(obj)
}

fn parse_rpc_object(obj: &Map<String, Value>) -> McpRpcMessage {
    let id = obj.get("id").cloned();
    let reply_id = valid_reply_id(id.as_ref());
    let version_ok = obj.get("jsonrpc").and_then(Value::as_str) == Some(JSONRPC_VERSION);
    if !version_ok {
        return McpRpcMessage::Invalid {
            id: reply_id,
            code: RPC_INVALID_REQUEST,
            message: "jsonrpc must be \"2.0\"".to_string(),
        };
    }
    let Some(method) = obj.get("method").and_then(Value::as_str).filter(|m| !m.is_empty()) else {
        return McpRpcMessage::Invalid {
            id: reply_id,
            code: RPC_INVALID_REQUEST,
            message: "method must be a non-empty string".to_string(),
        };
    };
    let Some(raw_id) = id else {
        return McpRpcMessage::Notification;
    };
    if !is_valid_id(&raw_id) {
        return McpRpcMessage::Invalid {
            id: Value::Null,
            code: RPC_INVALID_REQUEST,
            message: "id must be a string or number".to_string(),
        };
    }
    let params = match obj.get("params") {
        None | Some(Value::Null) => json!({}),
        Some(v) if v.is_object() => v.clone(),
        Some(_) => {
            return McpRpcMessage::Invalid {
                id: raw_id,
                code: RPC_INVALID_PARAMS,
                message: "params must be an object".to_string(),
            };
        }
    };
    McpRpcMessage::Request(McpRpcCall {
        id: raw_id,
        method: method.to_string(),
        params,
    })
}

fn is_valid_id(val: &Value) -> bool {
    val.is_string() || val.is_i64() || val.is_u64()
}

fn valid_reply_id(val: Option<&Value>) -> Value {
    match val {
        Some(v) if is_valid_id(v) => v.clone(),
        _ => Value::Null,
    }
}

pub fn rpc_result(id: Value, result: Value) -> Vec<u8> {
    let payload = json!({
        "jsonrpc": JSONRPC_VERSION,
        "id": id,
        "result": result,
    });
    serde_json::to_vec(&payload).unwrap_or_else(|_| b"{}".to_vec())
}

pub fn rpc_error(id: Value, code: i64, message: impl Into<String>) -> Vec<u8> {
    let payload = json!({
        "jsonrpc": JSONRPC_VERSION,
        "id": id,
        "error": {
            "code": code,
            "message": message.into(),
        }
    });
    serde_json::to_vec(&payload).unwrap_or_else(|_| b"{}".to_vec())
}

/// Formats an MCP tool result with text content and optional `structuredContent` (>= `2025-06-18`).
pub fn tool_result(object: Value, is_error: bool, version: &str) -> Value {
    let text = serde_json::to_string_pretty(&object).unwrap_or_else(|_| "{}".to_string());
    let mut map = Map::new();
    map.insert(
        "content".to_string(),
        json!([{ "type": "text", "text": text }]),
    );
    map.insert("isError".to_string(), Value::Bool(is_error));
    if supports_structured_content(version) {
        map.insert("structuredContent".to_string(), object);
    }
    Value::Object(map)
}

pub fn failure_result(message: impl Into<String>, version: &str) -> Value {
    tool_result(json!({ "error": message.into() }), true, version)
}
