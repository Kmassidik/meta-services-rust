//! Storage map payload parsing and topological tree validation (`RootCore/Storage/Storage*.swift`).
//!
//! Up to 8 MiB / 12,000 topologically validated nodes.

use serde::{Deserialize, Serialize};

pub const MAX_STORAGE_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_STORAGE_NODES: usize = 12_000;
pub const MAX_ERROR_CHARS: usize = 256;
pub const MAX_ROOT_CHARS: usize = 256;
pub const MAX_TIME_CHARS: usize = 32;
pub const MAX_NAME_CHARS: usize = 256;

const ALLOWED_TYPES: &[&str] = &["dir", "file", "other", "rest"];
const ALLOWED_KINDS: &[&str] = &[
    "code", "media", "model", "cache", "archive", "vm", "container", "log", "db", "system", "app",
    "other",
];
const ALLOWED_RECLAIMS: &[&str] = &["cache", "logs", "temp", "build", "trash", "old_vm"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageParseError {
    TooBig,
    NotAnAnswer,
    BrokenMap,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StorageProgress {
    pub entries: i64,
    pub bytes: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StorageDisk {
    #[serde(alias = "totalBytes")]
    pub total_bytes: i64,
    #[serde(alias = "usedBytes")]
    pub used_bytes: i64,
    #[serde(alias = "freeBytes")]
    pub free_bytes: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StorageNode {
    pub parent: i64,
    pub name: String,
    #[serde(rename = "type")]
    pub node_type: String,
    pub bytes: i64,
    pub files: i64,
    pub items: i64,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reclaim: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modified: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StorageMap {
    pub root: String,
    #[serde(alias = "finishedAt")]
    pub finished_at: String,
    pub seconds: f64,
    pub entries: i64,
    pub unreadable: i64,
    pub disk: StorageDisk,
    pub nodes: Vec<StorageNode>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoragePayload {
    #[serde(default)]
    pub scanning: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress: Option<StorageProgress>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub map: Option<StorageMap>,
}

pub fn parse_storage_payload(bytes: &[u8]) -> Result<StoragePayload, StorageParseError> {
    if bytes.len() > MAX_STORAGE_BYTES {
        return Err(StorageParseError::TooBig);
    }
    let raw: StoragePayload =
        serde_json::from_slice(bytes).map_err(|_| StorageParseError::NotAnAnswer)?;
    sanitize_storage(raw)
}

fn cut(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

pub fn validate_tree(nodes: &[StorageNode]) -> bool {
    if nodes.is_empty() || nodes.len() > MAX_STORAGE_NODES {
        return false;
    }
    for (idx, node) in nodes.iter().enumerate() {
        if !ALLOWED_TYPES.contains(&node.node_type.as_str()) {
            return false;
        }
        if !valid_parent(idx, node.parent, nodes) {
            return false;
        }
    }
    true
}

fn valid_parent(idx: usize, parent: i64, nodes: &[StorageNode]) -> bool {
    if idx == 0 {
        return parent == -1;
    }
    if parent < 0 || (parent as usize) >= idx {
        return false;
    }
    nodes[parent as usize].node_type == "dir"
}

fn sanitize_storage(raw: StoragePayload) -> Result<StoragePayload, StorageParseError> {
    let map = match raw.map {
        Some(m) => Some(sanitize_map(m)?),
        None => None,
    };
    Ok(StoragePayload {
        scanning: raw.scanning,
        progress: raw.progress.map(|p| StorageProgress {
            entries: p.entries.max(0),
            bytes: p.bytes.max(0),
        }),
        error: raw.error.map(|e| cut(&e, MAX_ERROR_CHARS)),
        map,
    })
}

fn sanitize_map(m: StorageMap) -> Result<StorageMap, StorageParseError> {
    if !validate_tree(&m.nodes) {
        return Err(StorageParseError::BrokenMap);
    }
    Ok(StorageMap {
        root: cut(&m.root, MAX_ROOT_CHARS),
        finished_at: cut(&m.finished_at, MAX_TIME_CHARS),
        seconds: if m.seconds.is_finite() { m.seconds.max(0.0) } else { 0.0 },
        entries: m.entries.max(0),
        unreadable: m.unreadable.max(0),
        disk: StorageDisk {
            total_bytes: m.disk.total_bytes.max(0),
            used_bytes: m.disk.used_bytes.max(0),
            free_bytes: m.disk.free_bytes.max(0),
        },
        nodes: m
            .nodes
            .into_iter()
            .map(|n| StorageNode {
                parent: n.parent,
                name: cut(&n.name, MAX_NAME_CHARS),
                node_type: n.node_type,
                bytes: n.bytes.max(0),
                files: n.files.max(0),
                items: n.items.max(0),
                kind: if ALLOWED_KINDS.contains(&n.kind.as_str()) { n.kind } else { "other".to_owned() },
                reclaim: n.reclaim.filter(|r| ALLOWED_RECLAIMS.contains(&r.as_str())),
                modified: n.modified,
            })
            .collect(),
    })
}
