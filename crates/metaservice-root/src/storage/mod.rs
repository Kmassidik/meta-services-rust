//! Storage map proxy and topological tree validation.

pub mod parse;
pub mod routes;

pub use parse::{
    parse_storage_payload, validate_tree, StorageDisk, StorageMap, StorageNode, StorageParseError,
    StoragePayload, StorageProgress, MAX_STORAGE_BYTES, MAX_STORAGE_NODES,
};
pub use routes::{router, StorageReply};
