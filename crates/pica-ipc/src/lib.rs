//! Bounded, versioned local IPC for Pica's desktop host.
//!
//! The transport carries secondary-launch open requests and structured `pica`
//! CLI control-plane commands. It never owns a workspace or UI state. Unix
//! sockets live in a current-user-only `0700` directory and use `0600`
//! permissions; no TCP listener is created.

#[cfg(unix)]
mod deadline;
mod framing;
mod protocol;
mod transport;

pub use framing::{read_json, write_json};
pub use protocol::{ClientKind, Handshake, PROTOCOL_VERSION, Request, Response};
pub use transport::{
    Endpoint, IpcClient, IpcConnection, IpcError, MAX_HANDSHAKE_BYTES, MAX_MESSAGE_BYTES,
    PendingConnection, SingleInstance,
};
