//! MCP Streamable HTTP server (`/mcp`) and operator management routes (`/api/mcp/*`).

pub mod protocol;
pub mod routes;
pub mod service;
pub mod tools;

pub use routes::router;
pub use service::{McpCaller, McpService};
