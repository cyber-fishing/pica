//! The MCP server: lifecycle, routing and the human-in-the-loop API.

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::sync::Arc;

use pica_export::{BundledEnvironment, ExportEnvironment};

use pica_workspace::WorkspaceSession;
use serde_json::{Value, json};

use crate::cache::DocumentCache;
use crate::error::McpError;
use crate::gate::DocGate;
use crate::history::ProposalState;
use crate::policy;
use crate::preview::{ProposalManifest, ProposalPreviewPage};
use crate::proposal::{
    PendingAgentProposal, ProposalAction, ProposalId, ProposalOutcome, ProposalReview,
    ProposalStore,
};
use crate::protocol::{
    self, INVALID_PARAMS, Incoming, METHOD_NOT_FOUND, PARSE_ERROR, RpcError, SERVER_ERROR,
};
use crate::resources::{self, Resource};
use crate::revision::{RevisionLedger, RevisionToken};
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
    live_clients: HashMap<u64, (bool, String)>,
    pub(crate) live: bool,
    pub(crate) editor_context: Option<Value>,
    pub(crate) pending_reveal: Option<crate::live::RevealRequest>,
    pub(crate) proposals: ProposalStore,
    pub(crate) ledger: RevisionLedger,
    pub(crate) cache: DocumentCache,
    pub(crate) export: Arc<dyn ExportEnvironment>,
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
            live_clients: HashMap::new(),
            live: false,
            editor_context: None,
            pending_reveal: None,
            proposals: ProposalStore::new(config.max_pending_proposals),
            ledger: RevisionLedger::default(),
            cache: DocumentCache::default(),
            export: Arc::new(BundledEnvironment::installed()),
            tools: tools::registry(),
            resources: resources::registry(),
        }
    }

    /// Replaces the machine `doc_export` runs on. This is a test seam: the
    /// product always uses the runtime installed with Pica.
    #[doc(hidden)]
    pub fn set_export_environment(&mut self, environment: Arc<dyn ExportEnvironment>) {
        self.export = environment;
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

    /// Replaces the write policy for every current and future Live client.
    /// Existing clients, pending proposals and document history are retained.
    pub fn set_mode(&mut self, mode: WriteMode) {
        self.config.mode = mode;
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

    /// Handles one message for an independent Live-Attached client. Lifecycle
    /// and client identity are scoped to the socket session while the workspace,
    /// revision ledger and proposal store remain shared with every other pane
    /// and client. `session` must be stable until [`Self::end_live_session`].
    pub fn handle_live_message(&mut self, session: u64, line: &str) -> Option<String> {
        self.with_live_client(session, |server| server.handle_message(line))
    }

    /// Handles a Live message, returning an immutable background job for the
    /// disk-scanning workspace search. Every write and every other method keeps
    /// the existing synchronous shared-session path.
    pub fn handle_live_message_deferred(
        &mut self,
        session: u64,
        line: &str,
    ) -> crate::live::LiveMessage {
        self.with_live_client(session, |server| {
            let incoming = protocol::parse(line);
            match incoming {
                Incoming::Notification | Incoming::Ignored => {
                    crate::live::LiveMessage::Response(None)
                }
                Incoming::Invalid { id, error } => {
                    crate::live::LiveMessage::Response(Some(protocol::failure(id.as_ref(), &error)))
                }
                Incoming::Request { id, method, params } => {
                    let name = (method == "tools/call")
                        .then(|| params.as_ref()?.get("name")?.as_str())
                        .flatten();
                    match name {
                        Some("workspace_search") => server.prepare_live_search(id, params),
                        Some("workspace_diagnostics") => {
                            server.prepare_live_diagnostics(id, params)
                        }
                        _ => {
                            let response = match server.dispatch(&method, params) {
                                Ok(result) => protocol::success(&id, result),
                                Err(error) => protocol::failure(Some(&id), &error),
                            };
                            server.tidy();
                            crate::live::LiveMessage::Response(Some(response))
                        }
                    }
                }
            }
        })
    }

    fn with_live_client<R>(&mut self, session: u64, run: impl FnOnce(&mut Self) -> R) -> R {
        let (initialized, client) = self
            .live_clients
            .get(&session)
            .cloned()
            .unwrap_or_else(|| (false, "unknown".to_owned()));
        let headless_initialized = std::mem::replace(&mut self.initialized, initialized);
        let headless_client = std::mem::replace(&mut self.client, client);
        let response = run(self);
        self.live_clients
            .insert(session, (self.initialized, self.client.clone()));
        self.initialized = headless_initialized;
        self.client = headless_client;
        response
    }

    /// Drops only the lifecycle state of a disconnected Live client. Pending
    /// proposals deliberately remain available for human review.
    pub fn end_live_session(&mut self, session: u64) {
        self.live_clients.remove(&session);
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

    /// Complete lightweight manifests for the local review surface. No diff
    /// text or queued proposal is cloned.
    pub fn review_manifests(&mut self) -> Vec<ProposalManifest> {
        let mut manifests = Vec::new();
        for proposal in self.proposals.iter() {
            let current = Self::review_current(&self.workspace, &mut self.ledger, proposal);
            manifests.push(ProposalManifest::build(proposal, current));
        }
        manifests
    }

    /// Builds one exact page of a selected proposal. Pages contain at most 64
    /// hunk records and 8 KiB of combined before/after text. Cursors are opaque
    /// and bound to the proposal's stable plan hash.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::ProposalNotFound`], [`McpError::PreviewCursorMismatch`],
    /// or [`McpError::ReviewUnavailable`] without modifying the proposal or workspace.
    pub fn review_preview_page(
        &mut self,
        id: ProposalId,
        cursor: Option<&str>,
    ) -> Result<ProposalPreviewPage, McpError> {
        let proposal = self
            .proposals
            .get(id)
            .ok_or(McpError::ProposalNotFound(id))?;
        let current = Self::review_current(&self.workspace, &mut self.ledger, proposal);
        ProposalPreviewPage::build(proposal, current, cursor)
    }

    fn review_current(
        workspace: &WorkspaceSession,
        ledger: &mut RevisionLedger,
        proposal: &PendingAgentProposal,
    ) -> Option<RevisionToken> {
        let path = match &proposal.action {
            ProposalAction::Edits { path, .. } => path,
            ProposalAction::Export(action) => &action.path,
            _ => return None,
        };
        let id = workspace.find_open(path)?;
        let revision = workspace.document(id)?.revision();
        Some(ledger.token(id, revision))
    }

    /// Applies a pending proposal exactly as `auto_apply` would, after checking
    /// that `expected_plan_hash` is the hash the human reviewed. A mismatch is
    /// rejected before the revision/disk/apply gate and changes nothing. A failure
    /// before anything changed (for example a revision conflict) leaves the
    /// proposal pending. Once the commit succeeded the proposal is removed, even
    /// when saving failed: the outcome then carries `save_error` and the document
    /// stays dirty in memory.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::ProposalNotFound`], [`McpError::PlanHashMismatch`], or
    /// the failure of the operation.
    pub fn accept_proposal(
        &mut self,
        id: ProposalId,
        expected_plan_hash: &str,
    ) -> Result<ProposalOutcome, McpError> {
        let proposal = self
            .proposals
            .get(id)
            .ok_or(McpError::ProposalNotFound(id))?;
        if proposal.plan_hash() != expected_plan_hash {
            return Err(McpError::PlanHashMismatch(id));
        }
        let mut gate = DocGate {
            workspace: &mut self.workspace,
            ledger: &mut self.ledger,
            cache: &mut self.cache,
            export: &*self.export,
        };
        let client = proposal.client.clone();
        let mut outcome = policy::apply(&mut gate, &client, &proposal.action)?;
        let state = match &outcome {
            ProposalOutcome::Renamed {
                remaining: Some(_), ..
            } => ProposalState::PartiallyApplied,
            _ => ProposalState::Accepted,
        };
        self.proposals.resolve(id, state);
        self.queue_rename_remainder(&client, &mut outcome);
        self.tidy();
        Ok(outcome)
    }

    /// A partially applied rename has already moved the entry, so the original
    /// proposal no longer describes the disk. Its failed updates are queued as
    /// a fresh proposal that does not rename again; accepting it retries only
    /// those updates.
    fn queue_rename_remainder(&mut self, client: &str, outcome: &mut ProposalOutcome) {
        let ProposalOutcome::Renamed {
            from,
            to,
            remaining: Some(plan),
            retry,
            ..
        } = outcome
        else {
            return;
        };
        let action = ProposalAction::Rename {
            from: from.clone(),
            to: to.clone(),
            references: Some(plan.clone()),
        };
        let mut gate = DocGate {
            workspace: &mut self.workspace,
            ledger: &mut self.ledger,
            cache: &mut self.cache,
            export: &*self.export,
        };
        *retry = ProposalReview::capture(&mut gate, &action)
            .ok()
            .and_then(|review| self.proposals.add(client, action, review).ok());
    }

    /// Discards a pending proposal.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::ProposalNotFound`].
    pub fn reject_proposal(&mut self, id: ProposalId) -> Result<(), McpError> {
        self.proposals
            .resolve(id, ProposalState::Rejected)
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
