//! The nine MCP tools, their required scopes, descriptions, JSON schemas, and size presets.

use root_store::mcp_store::McpScope;
use serde_json::{json, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpTool {
    ListMachines,
    MachineCapacity,
    ListVms,
    VmStatus,
    CreateVm,
    StartVm,
    StopVm,
    DeleteVm,
    GetRequest,
}

impl McpTool {
    pub const ALL: [Self; 9] = [
        Self::ListMachines,
        Self::MachineCapacity,
        Self::ListVms,
        Self::VmStatus,
        Self::CreateVm,
        Self::StartVm,
        Self::StopVm,
        Self::DeleteVm,
        Self::GetRequest,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ListMachines => "list_machines",
            Self::MachineCapacity => "machine_capacity",
            Self::ListVms => "list_vms",
            Self::VmStatus => "vm_status",
            Self::CreateVm => "create_vm",
            Self::StartVm => "start_vm",
            Self::StopVm => "stop_vm",
            Self::DeleteVm => "delete_vm",
            Self::GetRequest => "get_request",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "list_machines" => Some(Self::ListMachines),
            "machine_capacity" => Some(Self::MachineCapacity),
            "list_vms" => Some(Self::ListVms),
            "vm_status" => Some(Self::VmStatus),
            "create_vm" => Some(Self::CreateVm),
            "start_vm" => Some(Self::StartVm),
            "stop_vm" => Some(Self::StopVm),
            "delete_vm" => Some(Self::DeleteVm),
            "get_request" => Some(Self::GetRequest),
            _ => None,
        }
    }

    pub const fn scope(self) -> McpScope {
        match self {
            Self::ListMachines
            | Self::MachineCapacity
            | Self::ListVms
            | Self::VmStatus
            | Self::GetRequest => McpScope::Read,
            Self::CreateVm | Self::StartVm | Self::StopVm => McpScope::Create,
            Self::DeleteVm => McpScope::Destroy,
        }
    }

    pub const fn description(self) -> &'static str {
        match self {
            Self::ListMachines => "List the machines that can run VMs, with their free CPU, memory, disk and GPU. Free; use it first to see where a VM can go.",
            Self::MachineCapacity => "Show what a new VM can still get on one machine and which sizes (small, medium, large) fit. Free; use it before create_vm on a named machine.",
            Self::ListVms => "List the VMs your person created, with state, size, address and who created them. Free; VMs made by others are only counted.",
            Self::VmStatus => "Show one VM of your person: state, size, address, the SSH command, and why it stopped if it did. Free.",
            Self::CreateVm => "Create a VM and wait for it to run. Costs a VM against your person's quotas, which all of their tokens share.",
            Self::StartVm => "Start a stopped VM that your person created. Costs nothing extra; returns the VM when it runs.",
            Self::StopVm => "Stop a running VM that your person created. Its disk stays and it still counts against the quotas.",
            Self::DeleteVm => "Delete a VM that your person created, for good. Permanent: the VM and its disk are gone.",
            Self::GetRequest => "Check a request_id from create_vm, start_vm, stop_vm or delete_vm: still running, done (with the VM) or failed (with the reason).",
        }
    }

    pub fn input_schema(self) -> Value {
        match self {
            Self::ListMachines | Self::ListVms => json!({
                "type": "object",
                "properties": {},
                "required": [],
                "additionalProperties": false
            }),
            Self::MachineCapacity => json!({
                "type": "object",
                "properties": {
                    "machine": { "type": "string", "description": "Machine ID" }
                },
                "required": ["machine"],
                "additionalProperties": false
            }),
            Self::VmStatus | Self::StartVm | Self::StopVm | Self::DeleteVm => json!({
                "type": "object",
                "properties": {
                    "machine": { "type": "string", "description": "Machine ID" },
                    "vm_id": { "type": "string", "description": "Workload / VM ID" },
                    "idempotency_key": { "type": "string", "description": "Optional idempotency key" }
                },
                "required": ["machine", "vm_id"],
                "additionalProperties": false
            }),
            Self::CreateVm => json!({
                "type": "object",
                "properties": {
                    "machine": { "type": "string", "description": "Target machine ID" },
                    "name": { "type": "string", "description": "VM name" },
                    "size": { "type": "string", "enum": ["small", "medium", "large"] },
                    "vcpu": { "type": "integer", "minimum": 1 },
                    "ram_mb": { "type": "integer", "minimum": 512 },
                    "disk_gb": { "type": "integer", "minimum": 10 },
                    "gpu_memory_gb": { "type": "integer", "minimum": 1 },
                    "ssh_public_key": { "type": "string" },
                    "idempotency_key": { "type": "string" }
                },
                "required": [],
                "additionalProperties": false
            }),
            Self::GetRequest => json!({
                "type": "object",
                "properties": {
                    "request_id": { "type": "string", "description": "Request ID" }
                },
                "required": ["request_id"],
                "additionalProperties": false
            }),
        }
    }

    pub fn names() -> Vec<&'static str> {
        Self::ALL.iter().map(|t| t.as_str()).collect()
    }
}

pub fn tool_list() -> Vec<Value> {
    McpTool::ALL
        .iter()
        .map(|tool| {
            json!({
                "name": tool.as_str(),
                "description": tool.description(),
                "inputSchema": tool.input_schema(),
            })
        })
        .collect()
}

/// Named VM size preset `(vcpu, ram_mb, disk_gb)`.
pub fn size_preset(name: &str) -> Option<(i64, i64, i64)> {
    match name {
        "small" => Some((2, 2_048, 20)),
        "medium" => Some((4, 8_192, 50)),
        "large" => Some((8, 16_384, 100)),
        _ => None,
    }
}
