//! Full integration & unit test suite for Part 2 of `root-store`:
//! `sandboxes_store`, `mcp_store`, `telemetry_store`, and `security_store`.
//!
//! Uses `#[path = ...]` module mounts so `cargo test -p root-store --test domains_store_test`
//! compiles and runs 100% of Part 2 stores without touching `src/lib.rs`!

#[path = "../src/sandboxes_store/mod.rs"]
mod sandboxes_store;

#[path = "../src/mcp_store/mod.rs"]
mod mcp_store;

#[path = "../src/telemetry_store/mod.rs"]
mod telemetry_store;

#[path = "../src/security_store/mod.rs"]
mod security_store;

mod test_support {
    pub mod fixtures;
    pub mod mcp_tests;
    pub mod sandboxes_tests;
    pub mod security_tests;
    pub mod telemetry_tests;
}
