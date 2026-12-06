//! Interactive WebSocket terminal relay (`Terminal/` + `RootCore/Terminal/`).

pub mod bridge;
pub mod frames;
pub mod routes;
pub mod sessions;
pub mod tickets;

pub use frames::{CloseReason, HelperRefusal, TerminalFrames, TerminalSupport};
pub use routes::{router, TerminalService};
pub use sessions::{ConsoleRefusal, TerminalSessions};
pub use tickets::{ConsoleKey, TerminalTickets, TICKET_LIFETIME_SECONDS};
