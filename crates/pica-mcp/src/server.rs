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
use crate::history::DecisionActor;
use crate::identity::LiveAgent;
use crate::preview::{PreviewStatus, ProposalManifest, ProposalPreviewPage};
use crate::proposal::{
    PendingAgentProposal, ProposalAction, ProposalId, ProposalOutcome, ProposalStore,
};
use crate::protocol::{self, INVALID_PARAMS, Incoming, METHOD_NOT_FOUND, RpcError, SERVER_ERROR};
use crate::resources::{self, Resource};
use crate::revision::RevisionLedger;
use crate::stdio::{self, Frame};
use crate::tools::{self, Tool};

/// Whether and how agent writes take effect (docs §6.1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WriteMode {
    /// All write tools are refused.
    ReadOnly,
    /// Routine text edits apply directly into live memory for inline Keep/Revert
    /// review (without overwriting disk until kept); destructive renames and
    /// export overwrites still require pre-commit confirmation.
    InlineReview,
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
            Self::InlineReview => "inline_review",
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
            max_line_bytes: stdio::DEFAULT_MAX_LINE_BYTES,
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
    pub(crate) live_session: Option<u64>,
    pub(crate) live_agent: LiveAgent,
    allow_agent_review: bool,
    live_clients: HashMap<u64, (bool, String)>,
    pub(crate) live: bool,
    pub(crate) editor_context: Option<Value>,
    pub(crate) pending_reveal: Option<crate::live::RevealRequest>,
    pub(crate) proposals: ProposalStore,
    pub(crate) review_reads: crate::preview::ReviewReads,
    /// Actual Agent commits waiting for the desktop foreground to announce.
    pub(crate) agent_changes: Vec<crate::AgentChange>,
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
            live_session: None,
            live_agent: LiveAgent::default(),
            allow_agent_review: false,
            live_clients: HashMap::new(),
            live: false,
            editor_context: None,
            pending_reveal: None,
            proposals: ProposalStore::new(config.max_pending_proposals),
            review_reads: crate::preview::ReviewReads::default(),
            agent_changes: Vec::new(),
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

    /// Updates the live review switch without applying any pending proposal.
    pub fn set_agent_review(&mut self, enabled: bool) {
        self.allow_agent_review = enabled;
    }

    /// Whether a registered Reviewer may approve in the current write mode.
    #[must_use]
    pub fn agent_review_enabled(&self) -> bool {
        self.live && self.config.mode == WriteMode::ReviewRequired && self.allow_agent_review
    }

    /// Takes actual Agent commits since the previous desktop broadcast.
    /// Headless servers do not retain these UI-only records.
    pub fn take_agent_changes(&mut self) -> Vec<crate::AgentChange> {
        std::mem::take(&mut self.agent_changes)
    }

    /// Retains only real, non-noop Agent transactions for a Live desktop.
    pub(crate) fn record_agent_changes(&mut self, changes: Vec<crate::AgentChange>) {
        if self.live {
            self.agent_changes.extend(
                changes
                    .into_iter()
                    .filter(|change| change.client().is_some() && !change.edits.is_empty()),
            );
        }
    }

    /// Number of Live socket sessions that completed `initialize`.
    #[must_use]
    pub fn live_client_count(&self) -> usize {
        self.live_clients
            .values()
            .filter(|(initialized, _)| *initialized)
            .count()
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

    /// Handles a Live message, deferring workspace search, diagnostics and
    /// indexing to immutable jobs for the desktop executor.
    pub fn handle_live_message_deferred(
        &mut self,
        session: u64,
        line: &str,
    ) -> crate::live::LiveMessage {
        self.handle_live_message_as(session, LiveAgent::Anonymous, line)
    }

    /// Handles a request using the desktop host's current Live authorization.
    pub fn handle_live_message_as(
        &mut self,
        session: u64,
        agent: LiveAgent,
        line: &str,
    ) -> crate::live::LiveMessage {
        self.with_live_client(session, |server| {
            let previous = std::mem::replace(&mut server.live_agent, agent);
            let result = server.dispatch_live(line);
            server.live_agent = previous;
            result
        })
    }

    fn dispatch_live(&mut self, line: &str) -> crate::live::LiveMessage {
        let incoming = protocol::parse(line);
        match incoming {
            Incoming::Notification | Incoming::Ignored => crate::live::LiveMessage::Response(None),
            Incoming::Invalid { id, error } => {
                crate::live::LiveMessage::Response(Some(protocol::failure(id.as_ref(), &error)))
            }
            Incoming::Request { id, method, params } => {
                let name = (method == "tools/call")
                    .then(|| params.as_ref()?.get("name")?.as_str())
                    .flatten();
                if self.initialized
                    && self.live_agent != LiveAgent::Revoked
                    && method == "resources/read"
                    && let Some(uri) = params
                        .as_ref()
                        .and_then(|params| params.get("uri"))
                        .and_then(Value::as_str)
                    && uri.starts_with("pica://doc/")
                    && uri.ends_with("/backlinks")
                {
                    return self.prepare_live_backlinks_resource(id, uri.to_owned());
                }
                match name {
                    Some(_) if self.live_agent == LiveAgent::Revoked => {
                        crate::live::LiveMessage::Response(Some(crate::live::complete_tool(
                            id,
                            Err(crate::error::ToolFailure::new(
                                crate::ErrorCode::ReviewerRequired,
                                "this Live credential is no longer valid",
                            )
                            .into()),
                        )))
                    }
                    Some("workspace_search") => self.prepare_live_search(id, params),
                    Some("workspace_diagnostics") => self.prepare_live_diagnostics(id, params),
                    Some("workspace_apply_safe_fixes")
                        if self.initialized
                            && !self.live_agent.is_reviewer()
                            && self.config.mode != WriteMode::ReadOnly =>
                    {
                        self.prepare_live_safe_fixes(id, params)
                    }
                    Some("doc_rename")
                        if self.initialized
                            && !self.live_agent.is_reviewer()
                            && self.config.mode != WriteMode::ReadOnly
                            && params
                                .as_ref()
                                .and_then(|params| params.pointer("/arguments/update_links"))
                                .and_then(Value::as_bool)
                                != Some(false) =>
                    {
                        self.prepare_live_rename(id, params)
                    }
                    Some("proposal_accept")
                        if self.initialized
                            && self.live_agent.is_reviewer()
                            && self.agent_review_enabled()
                            && params
                                .as_ref()
                                .and_then(|params| params.pointer("/arguments/proposal_id"))
                                .and_then(Value::as_u64)
                                .and_then(|raw| self.proposals.get(ProposalId::new(raw)))
                                .is_some_and(|proposal| {
                                    matches!(proposal.action, ProposalAction::Export(_))
                                }) =>
                    {
                        self.prepare_live_export_accept(id, params)
                    }
                    Some("doc_export") if self.initialized && !self.live_agent.is_reviewer() => {
                        self.prepare_live_export(id, params)
                    }
                    Some("doc_backlinks") if self.initialized => {
                        self.prepare_live_backlinks(id, params)
                    }
                    _ => {
                        let response = match self.dispatch(&method, params) {
                            Ok(result) => protocol::success(&id, result),
                            Err(error) => protocol::failure(Some(&id), &error),
                        };
                        self.tidy();
                        crate::live::LiveMessage::Response(Some(response))
                    }
                }
            }
        }
    }

    pub(crate) fn with_live_client<R>(
        &mut self,
        session: u64,
        run: impl FnOnce(&mut Self) -> R,
    ) -> R {
        let (initialized, client) = self
            .live_clients
            .get(&session)
            .cloned()
            .unwrap_or_else(|| (false, "unknown".to_owned()));
        let headless_initialized = std::mem::replace(&mut self.initialized, initialized);
        let headless_client = std::mem::replace(&mut self.client, client);
        let previous_session = self.live_session.replace(session);
        let response = run(self);
        self.live_clients
            .insert(session, (self.initialized, self.client.clone()));
        self.initialized = headless_initialized;
        self.client = headless_client;
        self.live_session = previous_session;
        response
    }

    /// Drops only the lifecycle state of a disconnected Live client. Pending
    /// proposals deliberately remain available for human review. Returns
    /// whether an initialized client was removed, so unrelated IPC sessions do
    /// not clear transient editor feedback.
    pub fn end_live_session(&mut self, session: u64) -> bool {
        self.review_reads.disconnect(session);
        self.live_clients
            .remove(&session)
            .is_some_and(|(initialized, _)| initialized)
    }

    /// Ends desktop client lifecycles while preserving any queued proposals.
    pub fn end_all_live_sessions(&mut self) -> Vec<u64> {
        let sessions: Vec<_> = self.live_clients.keys().copied().collect();
        for session in &sessions {
            self.end_live_session(*session);
        }
        sessions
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
        let mut reader = stdio::Reader::new(self.config.max_line_bytes);
        loop {
            let response = match reader.read(&mut input)? {
                Frame::Eof => return Ok(()),
                Frame::Blank => None,
                Frame::Message(message) => self.handle_message(message),
                Frame::ParseError(response) => Some(response),
            };
            if let Some(response) = response {
                stdio::write_response(&mut output, &response)?;
            }
        }
    }

    /// The local host's pending proposals, oldest first.
    pub fn proposals(&self) -> impl Iterator<Item = &PendingAgentProposal> + '_ {
        self.proposals.iter()
    }

    /// Changes whenever a proposal is created, resolved, or has a new failure.
    pub fn review_generation(&self) -> u64 {
        self.proposals.generation()
    }

    /// The last failed decision for a pending proposal, as recorded for its Author.
    pub fn review_error(&self, id: ProposalId) -> Option<&str> {
        self.proposals.record(id)?.last_error_message()
    }

    /// Complete lightweight manifests for the local review surface. No diff
    /// text or queued proposal is cloned.
    pub fn review_manifests(&mut self) -> Vec<ProposalManifest> {
        let mut manifests = Vec::new();
        for proposal in self.proposals.iter() {
            let status = Self::review_status(&self.workspace, &mut self.ledger, proposal);
            manifests.push(ProposalManifest::build(proposal, status));
        }
        manifests
    }

    /// Lightweight recent review receipts, newest first in decision order.
    pub fn recent_review_decisions(&self, count: usize) -> Vec<crate::ReviewDecision> {
        self.proposals.recent_decisions(count)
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
        let status = Self::review_status(&self.workspace, &mut self.ledger, proposal);
        ProposalPreviewPage::build(proposal, status, cursor)
    }

    pub(crate) fn review_status(
        workspace: &WorkspaceSession,
        ledger: &mut RevisionLedger,
        proposal: &PendingAgentProposal,
    ) -> PreviewStatus {
        let path = match &proposal.action {
            ProposalAction::Edits { path, .. } => path,
            ProposalAction::Export(action) => &action.path,
            ProposalAction::Rename {
                references: Some(plan),
                ..
            } => {
                for (id, expected) in plan
                    .updates()
                    .iter()
                    .filter_map(|update| update.document_revision())
                {
                    let revision = workspace
                        .document(id)
                        .map(pica_editor::DocumentSession::revision);
                    if revision != Some(expected) {
                        return PreviewStatus::Stale {
                            current: revision.map(|revision| ledger.token(id, revision)),
                        };
                    }
                }
                return PreviewStatus::FileOperation;
            }
            _ => return PreviewStatus::FileOperation,
        };
        let current = workspace.find_open(path).and_then(|id| {
            workspace
                .document(id)
                .map(|document| ledger.token(id, document.revision()))
        });
        PreviewStatus::from_revision(proposal, current)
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
        let mut gate = DocGate {
            workspace: &mut self.workspace,
            ledger: &mut self.ledger,
            cache: &mut self.cache,
            export: &*self.export,
        };
        let mut changes = Vec::new();
        let result = self.proposals.accept(
            &mut gate,
            id,
            expected_plan_hash,
            DecisionActor::Human,
            &mut changes,
        );
        self.record_agent_changes(changes);
        if result.is_ok() {
            self.review_reads.finish(id);
        }
        self.tidy();
        result
    }

    /// Discards a pending proposal.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::ProposalNotFound`].
    pub fn reject_proposal(&mut self, id: ProposalId) -> Result<(), McpError> {
        let result = self.proposals.reject(id, DecisionActor::Human, None);
        if result.is_ok() {
            self.review_reads.finish(id);
        }
        self.tidy();
        result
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
