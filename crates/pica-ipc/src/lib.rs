//! Bounded, versioned local IPC for Pica's desktop host and background daemon.
//!
//! The transport carries secondary-launch open requests and structured `pica`
//! CLI control-plane commands. It never owns a workspace or UI state. On Unix
//! targets, sockets live in a current-user-only `0700` directory with `0600`
//! permissions. On Windows, the loopback transport binds strictly to
//! `127.0.0.1:<ephemeral>` and verifies a per-instance random auth token
//! stored in the current user's private directory.

mod deadline;
mod framing;
pub mod loopback;
mod protocol;
mod transport;

pub use framing::{read_json, write_json};
pub use protocol::{ClientKind, Handshake, PROTOCOL_VERSION, Request, Response};
pub use transport::{
    Endpoint, IpcClient, IpcConnection, IpcError, MAX_HANDSHAKE_BYTES, MAX_MESSAGE_BYTES,
    PendingConnection, SingleInstance,
};
