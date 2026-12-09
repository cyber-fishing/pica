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
    /// A `pica` CLI process sending a structured control-plane command.
    Cli,
    /// Legacy MCP client kind (retained until GPUI removal in M5).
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
    /// Execute a structured control-plane command against the running desktop UI /
    /// workspace engine.
    Command {
        /// Optional workspace path to verify against the open desktop workspace.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace: Option<PathBuf>,
        /// Command name (e.g. `ui_status`, `doc_read`, `doc_edit_section`, `proposal_list`).
        command: String,
        /// Structured JSON arguments object.
        #[serde(default)]
        args: serde_json::Value,
        /// Optional caller label shown in Agent activity / review history.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        client: Option<String>,
        /// Optional write-mode override (`read_only`, `review_required`, `auto_apply`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<String>,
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
    /// Structured JSON result of a [`Request::Command`].
    CommandResult {
        /// Command response payload.
        data: serde_json::Value,
    },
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
