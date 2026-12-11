//! Server methods: minimal MCP `initialize` handshake and direct control-plane
//! command execution (`execute_command` / `available_commands`).

use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::{ErrorCode, ToolFailure};
use crate::gate::DocGate;
use crate::identity::ProposalOwner;
use crate::protocol::{INVALID_REQUEST, RpcError};
use crate::server::{McpServer, parse_params};
use crate::tools::{self, ToolContext};

/// Protocol versions this server speaks, oldest first.
const SUPPORTED_VERSIONS: [&str; 3] = ["2024-11-05", "2025-03-26", "2025-06-18"];
/// The version offered when the client's is not supported.
const LATEST_VERSION: &str = "2025-06-18";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InitializeParams {
    protocol_version: String,
    client_info: Option<ClientInfo>,
}

#[derive(Deserialize)]
struct ClientInfo {
    name: String,
}

impl McpServer {
    pub(crate) fn initialize(&mut self, params: Option<Value>) -> Result<Value, RpcError> {
        if self.initialized {
            return Err(RpcError::new(
                INVALID_REQUEST,
                "already initialized; the client identity is fixed by the first initialize",
            ));
        }
        let params: InitializeParams = parse_params(params)?;
        if let Some(info) = params.client_info.filter(|info| !info.name.is_empty()) {
            self.client = info.name;
        }
        self.initialized = true;
        let version = if SUPPORTED_VERSIONS.contains(&params.protocol_version.as_str()) {
            params.protocol_version.as_str()
        } else {
            LATEST_VERSION
        };
        Ok(json!({
            "protocolVersion": version,
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "pica", "version": env!("CARGO_PKG_VERSION") },
        }))
    }

    /// Executes a registered control-plane command directly (protocol-free, without
    /// JSON-RPC/MCP framing or `initialize` handshake) for the `pica` CLI and Live
    /// desktop control plane.
    ///
    /// Preserves all Pica invariants: single canonical `WorkspaceSession` / `Rope`,
    /// `DocGate` optimistic revision validation, `WriteMode` policy enforcement,
    /// `ProposalStore` review ledger, `AgentChange` recording, and `RevealRequest`.
    ///
    /// # Errors
    ///
    /// Returns a structured [`ToolFailure`] when the command name is unknown,
    /// arguments fail schema/type deserialization, or a domain/revision/policy gate
    /// rejects the operation.
    pub fn execute_command(
        &mut self,
        client: &str,
        name: &str,
        arguments: Value,
        mode_override: Option<crate::server::WriteMode>,
    ) -> Result<Value, ToolFailure> {
        let tool = self
            .tools
            .iter()
            .find(|tool| tool.name() == name && (self.live || !tool.live_only()))
            .ok_or_else(|| {
                ToolFailure::new(
                    ErrorCode::InvalidArgument,
                    format!("unknown or unavailable command: {name}"),
                )
            })?;
        let effective_mode = mode_override.unwrap_or(self.config.mode);
        let effective_client = if client.trim().is_empty() {
            "pica-cli"
        } else {
            client.trim()
        };
        let mut agent_changes = Vec::new();
        let mut context = ToolContext {
            gate: DocGate {
                workspace: &mut self.workspace,
                ledger: &mut self.ledger,
                cache: &mut self.cache,
                export: &*self.export,
            },
            mode: effective_mode,
            client: effective_client,
            owner: ProposalOwner {
                session: None,
                principal: Some(effective_client.to_owned()),
            },
            proposals: &mut self.proposals,
            agent_changes: &mut agent_changes,
            max_payload_bytes: self.config.max_payload_bytes,
            editor_context: &self.editor_context,
            pending_reveal: &mut self.pending_reveal,
            dry_run: false,
        };
        let res = tools::run(&**tool, &mut context, arguments);
        self.record_agent_changes(agent_changes);
        self.tidy();
        match res {
            Ok(value) => Ok(value),
            Err(crate::error::ToolError::Failed(failure)) => Err(failure),
            Err(crate::error::ToolError::InvalidParams(message)) => {
                Err(ToolFailure::new(ErrorCode::InvalidArgument, message))
            }
        }
    }

    /// Returns the list of registered command names available in this server's mode.
    #[must_use]
    pub fn available_commands(&self) -> Vec<&'static str> {
        self.tools
            .iter()
            .filter(|tool| self.live || !tool.live_only())
            .map(|tool| tool.name())
            .collect()
    }
}
