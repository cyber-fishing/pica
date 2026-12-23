//! Wire messages. All fields are bounded by the outer frame limit.

use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::redaction::REDACTED_PLACEHOLDER;

/// Local IPC protocol version for single-instance forwarding and `pica` CLI control-plane commands.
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
}

/// The first frame on every connection.
///
/// Implements a custom [`fmt::Debug`] so `auth_token` is always printed as
/// `"[redacted]"` when present.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Handshake {
    /// The protocol the client understands.
    pub version: u32,
    /// The requested connection role.
    pub kind: ClientKind,
    /// Optional canonical workspace identity for CLI commands; desktop open
    /// requests leave this empty and carry their path in each request.
    pub workspace: Option<PathBuf>,
    /// Optional per-instance random auth token (required on loopback TCP
    /// transports such as Windows, omitted on filesystem-ACL Unix sockets).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_token: Option<String>,
}

impl fmt::Debug for Handshake {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Handshake")
            .field("version", &self.version)
            .field("kind", &self.kind)
            .field("workspace", &self.workspace)
            .field(
                "auth_token",
                &self.auth_token.as_ref().map(|_| REDACTED_PLACEHOLDER),
            )
            .finish()
    }
}

impl Handshake {
    /// A handshake for `kind`.
    #[must_use]
    pub const fn new(kind: ClientKind) -> Self {
        Self {
            version: LEGACY_VERSION,
            kind,
            workspace: None,
            auth_token: None,
        }
    }

    /// Pins a CLI connection to one canonical workspace.
    #[must_use]
    pub fn with_workspace(mut self, workspace: PathBuf) -> Self {
        self.workspace = Some(workspace);
        self
    }

    /// Attaches a per-instance loopback authentication token.
    #[must_use]
    pub fn with_auth_token(mut self, token: String) -> Self {
        self.auth_token = Some(token);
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
        /// Optional write-mode override (`read-only`, `review-required`, `auto-apply`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<String>,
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
    /// The host rejected a request without terminating the listener.
    Error {
        /// Stable machine-readable category.
        code: String,
        /// Safe human-readable detail.
        message: String,
        /// Optional actionable next-step hint for CLI/agent self-recovery.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hint: Option<String>,
    },
}

impl Response {
    /// Builds a [`Response::Error`] with no extra hint.
    #[must_use]
    pub fn error(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Error {
            code: code.into(),
            message: message.into(),
            hint: None,
        }
    }

    /// Builds a [`Response::Error`] carrying an actionable recovery hint.
    #[must_use]
    pub fn error_with_hint(
        code: impl Into<String>,
        message: impl Into<String>,
        hint: impl Into<String>,
    ) -> Self {
        Self::Error {
            code: code.into(),
            message: message.into(),
            hint: Some(hint.into()),
        }
    }
}
