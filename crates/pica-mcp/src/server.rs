//! The MCP server: lifecycle, routing and the human-in-the-loop API.

use std::io::{BufRead, Write};

use pica_workspace::WorkspaceSession;
use serde_json::{Value, json};

use crate::cache::DocumentCache;
use crate::error::McpError;
use crate::gate::DocGate;
use crate::policy;
use crate::proposal::{PendingAgentProposal, ProposalId, ProposalOutcome, ProposalStore};
use crate::protocol::{
    self, INVALID_PARAMS, Incoming, METHOD_NOT_FOUND, PARSE_ERROR, RpcError, SERVER_ERROR,
};
use crate::resources::{self, Resource};
use crate::revision::RevisionLedger;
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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ServerConfig {
    /// The write policy.
    pub mode: WriteMode,
    /// How many proposals may wait for review at once (default 256); a write
    /// beyond that fails with `TOO_MANY_PROPOSALS`.
    pub max_pending_proposals: usize,
    /// The most text one tool call may carry, summed over all its text
    /// arguments such as content, replacements and cell text (default 8 MiB);
    /// more fails with `INVALID_ARGUMENT`.
    pub max_payload_bytes: usize,
    /// The longest input line `serve` accepts (default 32 MiB); a longer line
    /// is skipped without being buffered and answered with a parse error.
    pub max_line_bytes: usize,
    /// How many documents opened by the server may stay open (default 64);
    /// beyond that the least recently used clean ones are closed.
    pub max_cached_documents: usize,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            mode: WriteMode::default(),
            max_pending_proposals: 256,
            max_payload_bytes: 8 << 20,
            max_line_bytes: 32 << 20,
            max_cached_documents: 64,
        }
    }
}

/// A headless MCP server over one workspace.
pub struct McpServer {
    pub(crate) workspace: WorkspaceSession,
    pub(crate) config: ServerConfig,
    pub(crate) initialized: bool,
    pub(crate) client: String,
    pub(crate) proposals: ProposalStore,
    pub(crate) ledger: RevisionLedger,
    pub(crate) cache: DocumentCache,
    pub(crate) tools: Vec<Box<dyn Tool>>,
    pub(crate) resources: Vec<Box<dyn Resource>>,
}

impl McpServer {
    /// Creates a server over `workspace`.
    #[must_use]
    pub fn new(workspace: WorkspaceSession, config: ServerConfig) -> Self {
        Self {
            workspace,
            config,
            initialized: false,
            client: "unknown".to_owned(),
            proposals: ProposalStore::new(config.max_pending_proposals),
            ledger: RevisionLedger::default(),
            cache: DocumentCache::default(),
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
        self.config.mode
    }

    /// Handles one incoming JSON-RPC message (one line). Returns the response
    /// line, or `None` for notifications.
    pub fn handle_message(&mut self, line: &str) -> Option<String> {
        match protocol::parse(line) {
            Incoming::Notification | Incoming::Ignored => None,
            Incoming::Invalid { id, error } => Some(protocol::failure(id.as_ref(), &error)),
            Incoming::Request { id, method, params } => {
                let response = match self.dispatch(&method, params) {
                    Ok(result) => protocol::success(&id, result),
                    Err(error) => protocol::failure(Some(&id), &error),
                };
                self.tidy();
                Some(response)
            }
        }
    }

    /// Reads newline-delimited messages until EOF, writing one response line
    /// each and flushing. Malformed input is answered, never fatal. A line
    /// longer than `max_line_bytes` is drained without being buffered and
    /// answered with one parse error.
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
            let response = match read_line(&mut input, &mut buffer, self.config.max_line_bytes)? {
                Line::Eof => return Ok(()),
                Line::TooLong => Some(protocol::failure(
                    None,
                    &RpcError::new(
                        PARSE_ERROR,
                        format!(
                            "parse error: the line is longer than {} bytes",
                            self.config.max_line_bytes
                        ),
                    ),
                )),
                Line::Complete => match std::str::from_utf8(&buffer) {
                    Ok(line) if line.trim().is_empty() => None,
                    Ok(line) => self.handle_message(line.trim()),
                    Err(_) => Some(protocol::failure(
                        None,
                        &RpcError::new(PARSE_ERROR, "parse error: input is not valid UTF-8"),
                    )),
                },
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

    /// Applies a pending proposal exactly as `auto_apply` would. A failure
    /// before anything changed (for example a revision conflict) leaves it
    /// pending. Once the commit succeeded the proposal is removed, even when
    /// saving failed: the outcome then carries `save_error` and the document
    /// stays dirty in memory.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::ProposalNotFound`] or the failure of the operation.
    pub fn accept_proposal(&mut self, id: ProposalId) -> Result<ProposalOutcome, McpError> {
        let proposal = self
            .proposals
            .get(id)
            .ok_or(McpError::ProposalNotFound(id))?;
        let mut gate = DocGate {
            workspace: &mut self.workspace,
            ledger: &mut self.ledger,
            cache: &mut self.cache,
        };
        let outcome = policy::apply(&mut gate, &proposal.client, &proposal.action)?;
        self.proposals.remove(id);
        self.tidy();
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

/// What [`read_line`] found.
enum Line {
    /// The input ended.
    Eof,
    /// A line is in the buffer.
    Complete,
    /// A line longer than the limit was skipped.
    TooLong,
}

/// Reads one `\n`-terminated line into `buffer`, at most `max` bytes of it.
/// A longer line is consumed to its end without being stored.
fn read_line(input: &mut impl BufRead, buffer: &mut Vec<u8>, max: usize) -> std::io::Result<Line> {
    buffer.clear();
    let mut too_long = false;
    loop {
        let available = input.fill_buf()?;
        if available.is_empty() {
            return Ok(if too_long {
                Line::TooLong
            } else if buffer.is_empty() {
                Line::Eof
            } else {
                Line::Complete
            });
        }
        let newline = available.iter().position(|&byte| byte == b'\n');
        let content = newline.unwrap_or(available.len());
        if !too_long {
            if buffer.len().saturating_add(content) > max {
                too_long = true;
                buffer.clear();
            } else if let Some(chunk) = available.get(..content) {
                buffer.extend_from_slice(chunk);
            }
        }
        input.consume(newline.map_or(content, |at| at + 1));
        if newline.is_some() {
            return Ok(if too_long {
                Line::TooLong
            } else {
                Line::Complete
            });
        }
    }
}
