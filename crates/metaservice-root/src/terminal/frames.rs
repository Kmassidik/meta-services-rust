//! Terminal close reasons, frame validation, helper refusal mapping, and capability check.

use root_store::Capabilities;

pub const NORMAL_CLOSE_CODE: u16 = 1000;
pub const POLICY_CLOSE_CODE: u16 = 1008;
pub const INTERNAL_CLOSE_CODE: u16 = 1011;

pub const MAX_INPUT_BYTES: usize = 65_536;
pub const MAX_TEXT_BYTES: usize = 64;
pub const MIN_COLS: i64 = 1;
pub const MAX_COLS: i64 = 500;
pub const MIN_ROWS: i64 = 1;
pub const MAX_ROWS: i64 = 300;

pub const NOT_SUPPORTED_MESSAGE: &str = "Update the helper on this machine to use the terminal.";
const MACOS_NAME: &str = "macos";
pub const NO_AGENT_TEXT: &str =
    "this VM is not ready for the terminal yet: its guest agent is not running";
pub const CONSOLE_OPEN_TEXT: &str = "this workload already has a console";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloseReason {
    pub code: u16,
    pub text: &'static str,
}

impl CloseReason {
    pub const SHELL_ENDED: Self = Self { code: NORMAL_CLOSE_CODE, text: "the shell ended" };
    pub const IDLE: Self = Self { code: NORMAL_CLOSE_CODE, text: "idle for 15 minutes" };
    pub const TOO_LONG: Self = Self { code: NORMAL_CLOSE_CODE, text: "the console ran for 8 hours" };
    pub const BROWSER_LEFT: Self = Self { code: NORMAL_CLOSE_CODE, text: "the console was closed" };
    pub const VM_STOPPED: Self = Self { code: NORMAL_CLOSE_CODE, text: "the VM stopped" };
    pub const VM_DELETED: Self = Self { code: NORMAL_CLOSE_CODE, text: "the VM was deleted" };
    pub const MACHINE_REMOVED: Self = Self { code: NORMAL_CLOSE_CODE, text: "the machine was removed" };
    pub const MACHINE_OFFLINE: Self = Self { code: INTERNAL_CLOSE_CODE, text: "the machine is offline" };
    pub const VM_UNAVAILABLE: Self = Self { code: INTERNAL_CLOSE_CODE, text: "the VM is not available" };
    pub const BAD_FRAME: Self = Self { code: POLICY_CLOSE_CODE, text: "that message is not allowed" };
    pub const CONSOLE_OPEN: Self = Self { code: INTERNAL_CLOSE_CODE, text: CONSOLE_OPEN_TEXT };
    pub const NO_AGENT: Self = Self { code: INTERNAL_CLOSE_CODE, text: NO_AGENT_TEXT };
}

/// Validates browser-to-helper WebSocket frames without inspecting keystroke contents.
pub struct TerminalFrames;

impl TerminalFrames {
    pub fn check_input(byte_count: usize) -> Option<CloseReason> {
        if byte_count <= MAX_INPUT_BYTES {
            return None;
        }
        Some(CloseReason::BAD_FRAME)
    }

    /// A text frame must be `{"resize":[cols,rows]}` with `1..=500`, `1..=300`, and `<= 64` bytes.
    pub fn check_resize(text: &str) -> Option<CloseReason> {
        if text.len() > MAX_TEXT_BYTES {
            return Some(CloseReason::BAD_FRAME);
        }
        let Ok(serde_json::Value::Object(map)) = serde_json::from_str::<serde_json::Value>(text) else {
            return Some(CloseReason::BAD_FRAME);
        };
        if map.len() != 1 {
            return Some(CloseReason::BAD_FRAME);
        }
        let Some(serde_json::Value::Array(items)) = map.get("resize") else {
            return Some(CloseReason::BAD_FRAME);
        };
        if items.len() != 2 {
            return Some(CloseReason::BAD_FRAME);
        }
        let (Some(cols), Some(rows)) = (items[0].as_i64(), items[1].as_i64()) else {
            return Some(CloseReason::BAD_FRAME);
        };
        let cols_ok = (MIN_COLS..=MAX_COLS).contains(&cols);
        let rows_ok = (MIN_ROWS..=MAX_ROWS).contains(&rows);
        if !cols_ok || !rows_ok {
            return Some(CloseReason::BAD_FRAME);
        }
        None
    }
}

/// Maps helper plain-HTTP refusal error codes to WebSocket close reasons.
pub struct HelperRefusal;

impl HelperRefusal {
    pub fn reason(code: Option<&str>) -> CloseReason {
        match code {
            Some("not_running") => CloseReason::VM_STOPPED,
            Some("console_open") => CloseReason::CONSOLE_OPEN,
            Some("no_agent") => CloseReason::NO_AGENT,
            _ => CloseReason::VM_UNAVAILABLE,
        }
    }
}

/// Checks whether a machine supports opening a terminal.
pub struct TerminalSupport;

impl TerminalSupport {
    pub fn is_supported(machine_os: &str, capabilities: Option<&Capabilities>) -> bool {
        let cap_terminal = capabilities.map(|c| c.terminal).unwrap_or(false);
        cap_terminal || machine_os == MACOS_NAME
    }
}
