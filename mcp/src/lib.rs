//! ghost-mcp: an MCP server for Ghost, the Owner's mail server, hosting
//! the anti-data-broker tooling.
//!
//! Two tool families:
//! - `ghost_*` — a deliberately small, read-only foundation over Ghost's
//!   own identity vocabulary (`vaccounts` / `valias`).
//! - `broker_*` — the data-broker campaign engine: registry merge, letter
//!   generation, reply classification, escalation, chasing. A Rust port of
//!   the upstream `fuck_data_brokers` tool (MIT), re-homed onto Ghost per
//!   the Owner's 2026-11-27 instruction, with one deliberate hardening the
//!   upstream does not have: every send passes this server's own gate
//!   (`gate`), which is default-deny and takes its approvals out of band.
//!
//! Fleet discipline (D-113): rmcp, modern era (2026-07-28) only.

pub mod classify;
pub mod engine;
pub mod error;
pub mod gate;
pub mod ghost;
pub mod law;
pub mod letters;
pub mod mail;
pub mod mailparse;
pub mod model;
pub mod pages;
pub mod registry;
pub mod server;
pub mod store;
pub mod text;
pub mod tools;

/// The server version, from the crate manifest.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Instructions handed to the driving agent at discovery time. Upstream's
/// words, renamed: they are operational rules, not decoration.
pub const INSTRUCTIONS: &str = "Helps one person make data brokers delete their information. Start with broker_status. Ask the person for their details; never invent them. Sending email needs an operator approval for the batch (broker_send explains); never send identity documents or follow links from broker replies.";
