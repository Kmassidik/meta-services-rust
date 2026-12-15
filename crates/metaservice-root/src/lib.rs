//! MetaService Parent control plane library: modules are added by the Phase 2/3 agents below.

// MODULES
pub mod agent_client;
pub mod agent_routes;
pub mod apps;
pub mod auth_routes;
pub mod bundle_routes;
pub mod bundle_service;
pub mod config;
pub mod external_services;
pub mod helper_update;
pub mod http;
pub mod images_routes;
pub mod job_maintenance;
pub mod join_share;
pub mod machine_settings_routes;
pub mod machines;
pub mod mcp;
pub mod monitor;
pub mod notification_routes;
pub mod office;
pub mod origin_routes;
pub mod remote;
pub mod sandboxes;
pub mod security;
pub mod security_audit;
pub mod server;
pub mod setup_gate;
pub mod ssh_key_service;
pub mod state;
pub mod storage;
pub mod terminal;
pub mod ui_routes;
pub mod workloads;
