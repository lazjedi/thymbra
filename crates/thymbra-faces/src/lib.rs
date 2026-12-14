//! Thin faces on top of `thymbra-core`: daemon IPC (ADR-017), local HTTP + SSE
//! and MCP (ADR-018).
//!
//! IPC is here since implementation step 4; HTTP comes with step 7 and MCP
//! with step 8 (`docs/adr/README.md`). Faces only call the core's public API,
//! so all of them apply the same rules (ADR-016).
//!
//! - [`protocol`]: the messages, JSON-RPC 2.0, one per line.
//! - [`endpoint`]: where a workspace's daemon listens.
//! - [`daemon`]: the daemon's side; [`client`]: the CLI's side.
//! - [`read`]: answers to read-only requests, straight from the files.
//! - [`notify`]: which engine events become OS notifications.

pub mod client;
pub mod daemon;
pub mod endpoint;
pub mod notify;
pub mod protocol;
pub mod read;
