//! Wire messages. All fields are bounded by the outer frame limit.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Latest local IPC protocol, adding authenticated MCP connections.
pub const PROTOCOL_VERSION: u32 = 2;
pub(crate) const LEGACY_VERSION: u32 = 1;

/// Why a client connected to the desktop socket.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientKind {
    /// A second desktop process forwarding a file or folder.
    Desktop,
    /// A CLI process attaching its MCP stdio session to the desktop.
    Mcp,
}

/// The first frame on every connection.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Handshake {
    /// The protocol the client understands.
    pub version: u32,
    /// The requested connection role.
    pub kind: ClientKind,
    /// Canonical workspace identity for MCP; desktop open requests leave this
    /// empty and carry their path in each request.
    pub workspace: Option<PathBuf>,
    // Do not add Debug or include the secret in error details.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) credential: Option<String>,
}

impl Handshake {
    /// A credential-free handshake, compatible with existing hosts.
    #[must_use]
    pub const fn new(kind: ClientKind) -> Self {
        Self {
            version: LEGACY_VERSION,
            kind,
            workspace: None,
            credential: None,
        }
    }

    /// Pins an MCP connection to one canonical workspace.
    #[must_use]
    pub fn with_workspace(mut self, workspace: PathBuf) -> Self {
        self.workspace = Some(workspace);
        self
    }
}

/// One request after a successful handshake.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    /// Bring the existing desktop window to the foreground.
    Activate,
    /// Open and activate a canonical or user-supplied local path.
    Open {
        /// The file or folder to open.
        path: PathBuf,
    },
    /// Handle one newline-free MCP JSON-RPC message.
    Mcp {
        /// The complete JSON-RPC message.
        message: String,
    },
}

/// One response to a request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Response {
    /// The connection handshake succeeded.
    Ready {
        /// The server's protocol version.
        version: u32,
    },
    /// The desktop accepted the open request.
    Opened,
    /// The MCP response; notifications have no response body.
    Mcp {
        /// A JSON-RPC response, or `None` for a notification.
        message: Option<String>,
    },
    /// The host rejected a request without terminating the listener.
    Error {
        /// Stable machine-readable category.
        code: String,
        /// Safe human-readable detail.
        message: String,
    },
}
