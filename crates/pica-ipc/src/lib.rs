//! Bounded, versioned local IPC for Pica's desktop host.
//!
//! The transport carries secondary-launch open requests and Live-Attached MCP
//! messages. It never owns a workspace or a GPUI entity. Unix sockets live in
//! a current-user-only directory and use `0600` permissions; no TCP listener is
//! created. This crate must remain free of GPUI dependencies.

#[cfg(unix)]
mod deadline;
mod framing;
mod protocol;
mod transport;

pub use framing::{read_json, write_json};
pub use protocol::{ClientKind, Handshake, PROTOCOL_VERSION, Request, Response};
pub use transport::{
    Endpoint, IpcClient, IpcConnection, IpcError, PendingConnection, SingleInstance,
};
