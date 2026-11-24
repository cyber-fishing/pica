//! The MCP server: lifecycle, routing and the human-in-the-loop API.

use std::io::{BufRead, Write};

use pica_workspace::WorkspaceSession;
use serde_json::{Value, json};

use crate::error::McpError;
use crate::policy;
use crate::proposal::{PendingAgentProposal, ProposalId, ProposalOutcome, ProposalStore};
use crate::protocol::{
    self, INVALID_PARAMS, Incoming, METHOD_NOT_FOUND, PARSE_ERROR, RpcError, SERVER_ERROR,
};
use crate::resources::{self, Resource};
use crate::tools::{self, Tool};

/// Whether and how agent writes take effect (docs §6.1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WriteMode {
    /// All write tools are refused.
    ReadOnly,
    /// Writes become pending proposals that a human accepts or rejects.
    #[default]
    ReviewRequired,
    /// Writes are applied and saved immediately.
    AutoApply,
}

impl WriteMode {
    /// The mode's name in configuration and `pica://workspace/info`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::ReviewRequired => "review_required",
            Self::AutoApply => "auto_apply",
        }
    }
}

/// Server configuration.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ServerConfig {
    /// The write policy.
    pub mode: WriteMode,
}

/// A headless MCP server over one workspace.
pub struct McpServer {
    pub(crate) workspace: WorkspaceSession,
    pub(crate) mode: WriteMode,
    pub(crate) initialized: bool,
    pub(crate) client: String,
    pub(crate) proposals: ProposalStore,
    pub(crate) tools: Vec<Box<dyn Tool>>,
    pub(crate) resources: Vec<Box<dyn Resource>>,
}

impl McpServer {
    /// Creates a server over `workspace`.
    #[must_use]
    pub fn new(workspace: WorkspaceSession, config: ServerConfig) -> Self {
        Self {
            workspace,
            mode: config.mode,
            initialized: false,
            client: "unknown".to_owned(),
            proposals: ProposalStore::default(),
            tools: tools::registry(),
            resources: resources::registry(),
        }
    }

    /// The workspace.
    #[must_use]
    pub fn workspace(&self) -> &WorkspaceSession {
        &self.workspace
    }

    /// The workspace, mutably: for the desktop host, which attaches panes to
    /// open documents and edits as the user. Not reachable through MCP.
    pub fn workspace_mut(&mut self) -> &mut WorkspaceSession {
        &mut self.workspace
    }

    /// The write mode.
    #[must_use]
    pub fn mode(&self) -> WriteMode {
        self.mode
    }

    /// Handles one incoming JSON-RPC message (one line). Returns the response
    /// line, or `None` for notifications.
    pub fn handle_message(&mut self, line: &str) -> Option<String> {
        match protocol::parse(line) {
            Incoming::Notification | Incoming::Ignored => None,
            Incoming::Invalid { id, error } => Some(protocol::failure(id.as_ref(), &error)),
            Incoming::Request { id, method, params } => {
                Some(match self.dispatch(&method, params) {
                    Ok(result) => protocol::success(&id, result),
                    Err(error) => protocol::failure(Some(&id), &error),
                })
            }
        }
    }

    /// Reads newline-delimited messages until EOF, writing one response line
    /// each and flushing. Malformed input is answered, never fatal.
    ///
    /// # Errors
    ///
    /// Returns the first I/O error of `input` or `output`.
    pub fn serve(
        &mut self,
        mut input: impl BufRead,
        mut output: impl Write,
    ) -> std::io::Result<()> {
        let mut buffer = Vec::new();
        loop {
            buffer.clear();
            if input.read_until(b'\n', &mut buffer)? == 0 {
                return Ok(());
            }
            let response = match std::str::from_utf8(&buffer) {
                Ok(line) if line.trim().is_empty() => None,
                Ok(line) => self.handle_message(line.trim()),
                Err(_) => Some(protocol::failure(
                    None,
                    &RpcError::new(PARSE_ERROR, "parse error: input is not valid UTF-8"),
                )),
            };
            if let Some(response) = response {
                output.write_all(response.as_bytes())?;
                output.write_all(b"\n")?;
                output.flush()?;
            }
        }
    }

    /// The proposals awaiting review, oldest first. Human-only: no MCP method
    /// exposes them.
    pub fn proposals(&self) -> impl Iterator<Item = &PendingAgentProposal> + '_ {
        self.proposals.iter()
    }

    /// Applies a pending proposal exactly as `auto_apply` would, and removes
    /// it. On failure (for example a revision conflict) it stays pending.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::ProposalNotFound`] or the failure of the operation.
    pub fn accept_proposal(&mut self, id: ProposalId) -> Result<ProposalOutcome, McpError> {
        let proposal = self
            .proposals
            .get(id)
            .ok_or(McpError::ProposalNotFound(id))?;
        let outcome = policy::apply(&mut self.workspace, &proposal.client, &proposal.action)?;
        self.proposals.remove(id);
        Ok(outcome)
    }

    /// Discards a pending proposal.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::ProposalNotFound`].
    pub fn reject_proposal(&mut self, id: ProposalId) -> Result<(), McpError> {
        self.proposals
            .remove(id)
            .map(|_| ())
            .ok_or(McpError::ProposalNotFound(id))
    }

    fn dispatch(&mut self, method: &str, params: Option<Value>) -> Result<Value, RpcError> {
        if !self.initialized && !matches!(method, "initialize" | "ping") {
            return Err(RpcError::new(SERVER_ERROR, "server not initialized"));
        }
        match method {
            "initialize" => self.initialize(params),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(self.tools_list()),
            "tools/call" => self.tools_call(params),
            "resources/list" => Ok(self.resources_list()),
            "resources/templates/list" => Ok(self.resource_templates_list()),
            "resources/read" => self.resources_read(params),
            _ => Err(RpcError::new(
                METHOD_NOT_FOUND,
                format!("method not found: {method}"),
            )),
        }
    }
}

/// Deserialises request parameters, mapping failure to `-32602`.
pub(crate) fn parse_params<T: serde::de::DeserializeOwned>(
    params: Option<Value>,
) -> Result<T, RpcError> {
    serde_json::from_value(params.unwrap_or_else(|| json!({})))
        .map_err(|error| RpcError::new(INVALID_PARAMS, format!("invalid params: {error}")))
}
