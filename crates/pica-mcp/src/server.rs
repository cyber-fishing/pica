//! The Pica semantic command engine: in-process command dispatch and
//! human-in-the-loop review API.

use std::sync::Arc;

use pica_buffer::TextSource as _;
use pica_export::{BundledEnvironment, ExportEnvironment};
use pica_workspace::WorkspaceSession;
use serde_json::Value;

use crate::cache::DocumentCache;
use crate::cow::{
    CowBaseHistory, CowBranchId, CowBranchSummary, CowMergeReport, CowSessionStore,
    PendingMergeConflict,
};
use crate::error::{ErrorCode, McpError, ToolFailure};
use crate::gate::DocGate;
use crate::history::DecisionActor;
use crate::preview::{PreviewStatus, ProposalManifest, ProposalPreviewPage};
use crate::proposal::{
    PendingAgentProposal, ProposalAction, ProposalId, ProposalOutcome, ProposalStore,
};
use crate::revision::RevisionLedger;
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
    /// The mode's canonical name in configuration and responses.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::InlineReview => "inline_review",
            Self::ReviewRequired => "review_required",
            Self::AutoApply => "auto_apply",
        }
    }

    /// Parses a write mode name in either kebab-case (`inline-review`) or
    /// snake_case (`inline_review`).
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "read-only" | "read_only" => Some(Self::ReadOnly),
            "inline-review" | "inline_review" => Some(Self::InlineReview),
            "review-required" | "review_required" => Some(Self::ReviewRequired),
            "auto-apply" | "auto_apply" => Some(Self::AutoApply),
            _ => None,
        }
    }
}

/// Default response size budget for capped command/batch outputs (40,000 chars).
pub const DEFAULT_MAX_RESPONSE_CHARS: usize = 40_000;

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
    /// How many documents opened by the server may stay open (default 64);
    /// beyond that the least recently used clean ones are closed.
    pub max_cached_documents: usize,
    /// Maximum characters in one capped command or batch response before
    /// truncation with a pagination/section guidance notice (default 40,000).
    pub max_response_chars: usize,
    /// Recency window in milliseconds for multi-agent collision detection
    /// (default 5 minutes).
    pub collision_window_ms: u64,
    /// When `true`, `WriteMode::AutoApply` commits edits to the live in-memory
    /// buffer and leaves disk persistence to the host's asynchronous `SaveFlow`
    /// instead of blocking the UI thread with synchronous `fsync` (#599 L4).
    pub defer_auto_apply_save: bool,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            mode: WriteMode::default(),
            max_pending_proposals: 256,
            max_payload_bytes: 8 << 20,
            max_cached_documents: 64,
            max_response_chars: DEFAULT_MAX_RESPONSE_CHARS,
            collision_window_ms: crate::activity::DEFAULT_COLLISION_WINDOW_MS,
            defer_auto_apply_save: false,
        }
    }
}

/// A headless semantic command engine over one workspace.
pub struct McpServer {
    pub(crate) workspace: WorkspaceSession,
    pub(crate) config: ServerConfig,
    allow_agent_review: bool,
    pub(crate) live: bool,
    pub(crate) editor_context: Option<Value>,
    pub(crate) pending_reveal: Option<crate::live::RevealRequest>,
    pub(crate) proposals: ProposalStore,
    /// Copy-on-Write multi-agent session branches and pending merge conflicts.
    pub(crate) cow: CowSessionStore,
    /// Bounded pre-Agent canonical snapshot history for automatic concurrent 3-way merge.
    pub(crate) cow_history: CowBaseHistory,
    /// Actual Agent commits waiting for the desktop foreground to announce.
    pub(crate) agent_changes: Vec<crate::AgentChange>,
    pub(crate) ledger: RevisionLedger,
    pub(crate) cache: DocumentCache,
    pub(crate) export: Arc<dyn ExportEnvironment>,
    pub(crate) tools: Vec<Box<dyn Tool>>,
}

impl McpServer {
    /// Creates a server over `workspace`.
    #[must_use]
    pub fn new(workspace: WorkspaceSession, config: ServerConfig) -> Self {
        Self {
            workspace,
            config,
            allow_agent_review: false,
            live: false,
            editor_context: None,
            pending_reveal: None,
            proposals: ProposalStore::new(config.max_pending_proposals),
            cow: CowSessionStore::default(),
            cow_history: CowBaseHistory::default(),
            agent_changes: Vec::new(),
            ledger: RevisionLedger::default(),
            cache: DocumentCache::default(),
            export: Arc::new(BundledEnvironment::installed()),
            tools: tools::registry(),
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
    /// open documents and edits as the user.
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

    /// Whether agent review is enabled in the current write mode.
    #[must_use]
    pub fn agent_review_enabled(&self) -> bool {
        self.live && self.config.mode == WriteMode::ReviewRequired && self.allow_agent_review
    }

    /// Takes actual Agent commits since the previous desktop broadcast.
    /// Headless servers do not retain these UI-only records.
    pub fn take_agent_changes(&mut self) -> Vec<crate::AgentChange> {
        std::mem::take(&mut self.agent_changes)
    }

    /// Takes multi-agent CoW merge conflicts generated since the previous
    /// desktop broadcast so they render in the unified editor review surface.
    pub fn take_merge_conflicts(&mut self) -> Vec<PendingMergeConflict> {
        self.cow.take_pending_conflicts()
    }

    /// Number of currently active Agent Copy-on-Write branches.
    #[must_use]
    pub fn cow_branch_count(&self) -> usize {
        self.cow.branch_count()
    }

    /// Compact summaries of all active Agent Copy-on-Write branches.
    #[must_use]
    pub fn cow_summaries(&self) -> Vec<CowBranchSummary> {
        self.cow.summaries()
    }

    /// Merges selected (or all) open CoW branches into the live workspace using
    /// 3-way/N-branch merge, emitting attributed changes and structured conflicts
    /// for the unified editor inline review surface.
    ///
    /// # Errors
    ///
    /// Returns [`ToolFailure`] if a target document fails validation or I/O.
    pub fn cow_merge_branches(
        &mut self,
        branch_ids: Option<&[CowBranchId]>,
    ) -> Result<CowMergeReport, ToolFailure> {
        if self.config.mode == WriteMode::ReadOnly {
            return Err(ToolFailure::new(
                ErrorCode::WriteForbidden,
                "the server runs in read_only mode; writes are disabled",
            ));
        }
        let persist_to_disk = self.config.mode == WriteMode::AutoApply;
        let mut agent_changes = Vec::new();
        let mut new_snapshots = Vec::new();
        let mut gate = DocGate::new(
            &mut self.workspace,
            &mut self.ledger,
            &mut self.cache,
            &*self.export,
        )
        .with_cow_history(Some(&self.cow_history));
        let report = self.cow.merge_branches(
            &mut gate,
            branch_ids,
            &mut agent_changes,
            &mut new_snapshots,
            persist_to_disk,
        )?;
        for (path, rev, text) in new_snapshots {
            self.cow_history.record(&path, rev, text);
        }
        self.record_agent_changes(agent_changes);
        self.tidy();
        Ok(report)
    }

    /// Discards one CoW branch (or all branches when `branch_id` is `None`).
    pub fn cow_discard_branches(&mut self, branch_id: Option<CowBranchId>) -> Vec<u64> {
        self.cow.discard(branch_id)
    }

    /// Runs a registered tool inside a freshly constructed [`crate::tools::ToolContext`],
    /// recording resulting CoW base snapshots and live Agent changes.
    pub(crate) fn run_tool_in_context(
        &mut self,
        tool_index: usize,
        effective_mode: WriteMode,
        effective_client: &str,
        arguments: Value,
        dry_run_override: bool,
    ) -> Result<Value, crate::error::ToolError> {
        let mut agent_changes = Vec::new();
        let mut new_base_snapshots = Vec::new();
        let cow_hist = (effective_mode == WriteMode::InlineReview).then_some(&self.cow_history);
        let mut context = crate::tools::ToolContext {
            gate: DocGate::new(
                &mut self.workspace,
                &mut self.ledger,
                &mut self.cache,
                &*self.export,
            )
            .with_cow_history(cow_hist),
            mode: effective_mode,
            client: effective_client,
            owner: crate::identity::ProposalOwner {
                session: None,
                principal: Some(effective_client.to_owned()),
            },
            proposals: &mut self.proposals,
            cow: &mut self.cow,
            new_base_snapshots: &mut new_base_snapshots,
            agent_changes: &mut agent_changes,
            max_payload_bytes: self.config.max_payload_bytes,
            editor_context: &self.editor_context,
            pending_reveal: &mut self.pending_reveal,
            dry_run: dry_run_override,
            cow_requested: false,
            defer_auto_apply_save: self.config.defer_auto_apply_save,
        };
        let res = crate::tools::run(&*self.tools[tool_index], &mut context, arguments);
        for (path, rev, text) in new_base_snapshots {
            self.cow_history.record(&path, rev, text);
        }
        self.record_agent_changes(agent_changes);
        self.tidy();
        res
    }

    /// Returns recently tracked agent touches for this workspace across active
    /// sessions (used for multi-agent collision inspection and diagnostics).
    #[must_use]
    pub fn recent_agent_touches(&self) -> Vec<crate::AgentTouch> {
        crate::activity::workspace_recent_touches(self.workspace.root())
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
        let mut gate = DocGate::new(
            &mut self.workspace,
            &mut self.ledger,
            &mut self.cache,
            &*self.export,
        );
        let mut changes = Vec::new();
        let result = self.proposals.accept(
            &mut gate,
            id,
            expected_plan_hash,
            DecisionActor::Human,
            &mut changes,
        );
        self.record_agent_changes(changes);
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
        self.tidy();
        result
    }

    /// Rejects one `edit_index` (or one block sub-range via `updated_replacement`)
    /// inside a staged `ProposalAction::Edits` proposal without discarding sibling
    /// edits. Returns `Ok(true)` when the entire proposal has been resolved.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::ProposalNotFound`] or [`McpError::Tool`].
    pub fn reject_proposal_edit(
        &mut self,
        id: ProposalId,
        edit_index: usize,
        updated_replacement: Option<String>,
    ) -> Result<bool, McpError> {
        let mut drop_whole = false;
        let updated_action = {
            let proposal = self
                .proposals
                .get_mut(id)
                .ok_or(McpError::ProposalNotFound(id))?;
            let ProposalAction::Edits { edits, .. } = &mut proposal.action else {
                return self.reject_proposal(id).map(|()| true);
            };
            if edit_index >= edits.len() {
                return Err(McpError::ProposalNotFound(id));
            }
            if let Some(new_rep) = updated_replacement {
                let is_noop = match &proposal.review.base {
                    crate::proposal::ReviewBase::Edits(base_rope) => {
                        let r = edits[edit_index].range.clone();
                        r.end <= base_rope.end() && base_rope.slice(r) == new_rep
                    }
                    crate::proposal::ReviewBase::FileOperation => false,
                };
                if is_noop {
                    edits.remove(edit_index);
                } else {
                    edits[edit_index].replacement = new_rep;
                }
            } else {
                edits.remove(edit_index);
            }
            if edits.is_empty() {
                drop_whole = true;
                None
            } else {
                Some(proposal.action.clone())
            }
        };
        if drop_whole {
            self.reject_proposal(id)?;
            return Ok(true);
        }
        if let Some(action) = updated_action {
            let review = {
                let mut gate = DocGate::new(
                    &mut self.workspace,
                    &mut self.ledger,
                    &mut self.cache,
                    &*self.export,
                );
                crate::proposal::ProposalReview::capture(&mut gate, &action)?
            };
            if let Some(proposal) = self.proposals.get_mut(id) {
                proposal.review = review;
            }
            self.proposals.bump_generation();
        }
        self.tidy();
        Ok(false)
    }

    /// Accepts one `edit_index` (or one block sub-range via `sub_edit`) inside a
    /// staged `ProposalAction::Edits` proposal, shifting any remaining edits to
    /// the newly committed revision. Returns `(outcome, fully_resolved)`.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::ProposalNotFound`], [`McpError::PlanHashMismatch`], or
    /// the underlying edit gate error.
    pub fn accept_proposal_edit(
        &mut self,
        id: ProposalId,
        edit_index: usize,
        sub_edit: Option<pica_buffer::TextEdit>,
    ) -> Result<(ProposalOutcome, bool), McpError> {
        let (path, base_revision, client, total_edits, chosen_edit) = {
            let proposal = self
                .proposals
                .get(id)
                .ok_or(McpError::ProposalNotFound(id))?;
            let ProposalAction::Edits {
                path,
                base_revision,
                edits,
            } = &proposal.action
            else {
                let hash = proposal.plan_hash().to_owned();
                let outcome = self.accept_proposal(id, &hash)?;
                return Ok((outcome, true));
            };
            if edit_index >= edits.len() {
                return Err(McpError::ProposalNotFound(id));
            }
            if edits.len() == 1 && sub_edit.is_none() {
                let hash = proposal.plan_hash().to_owned();
                let outcome = self.accept_proposal(id, &hash)?;
                return Ok((outcome, true));
            }
            let chosen = sub_edit
                .clone()
                .unwrap_or_else(|| edits[edit_index].clone());
            (
                path.clone(),
                *base_revision,
                proposal.client.clone(),
                edits.len(),
                chosen,
            )
        };

        let delta = chosen_edit.replacement.len() as isize
            - (chosen_edit.range.end.get() as isize - chosen_edit.range.start.get() as isize);
        let single_action = ProposalAction::Edits {
            path: path.clone(),
            base_revision,
            edits: vec![chosen_edit.clone()],
        };
        let mut changes = Vec::new();
        let outcome = {
            let mut gate = DocGate::new(
                &mut self.workspace,
                &mut self.ledger,
                &mut self.cache,
                &*self.export,
            );
            crate::policy::apply(&mut gate, &client, &single_action, &mut changes)?
        };
        self.record_agent_changes(changes);

        let new_rev = match &outcome {
            ProposalOutcome::Edited { revision, .. } => *revision,
            _ => {
                self.tidy();
                return Ok((outcome, true));
            }
        };

        let shift = |off: pica_buffer::BufferOffset, d: isize| -> pica_buffer::BufferOffset {
            let v = (off.get() as isize + d).max(0) as usize;
            pica_buffer::BufferOffset::new(v)
        };
        let mut remaining_empty = false;
        let next_action = {
            let Some(proposal) = self.proposals.get_mut(id) else {
                self.tidy();
                return Ok((outcome, true));
            };
            if let ProposalAction::Edits {
                base_revision: rev,
                edits,
                ..
            } = &mut proposal.action
            {
                *rev = new_rev;
                if sub_edit.is_some() {
                    // The accepted block slice now matches `replacement` in the live document;
                    // widen/shrink `edits[edit_index].range.end` by `delta` and keep the same
                    // `replacement` so accepted blocks collapse cleanly while undecided sibling
                    // blocks remain pending.
                    let cur = &mut edits[edit_index];
                    cur.range.end = shift(cur.range.end, delta);
                    if let Some(doc_id) = self.workspace.find_open(&path)
                        && let Some(doc) = self.workspace.document(doc_id)
                        && cur.range.end <= doc.text().end()
                        && doc.text().slice(cur.range.clone()) == cur.replacement
                    {
                        edits.remove(edit_index);
                        for later in edits.iter_mut().skip(edit_index) {
                            later.range.start = shift(later.range.start, delta);
                            later.range.end = shift(later.range.end, delta);
                        }
                    } else {
                        for later in edits.iter_mut().skip(edit_index + 1) {
                            later.range.start = shift(later.range.start, delta);
                            later.range.end = shift(later.range.end, delta);
                        }
                    }
                } else {
                    edits.remove(edit_index);
                    for later in edits.iter_mut().skip(edit_index) {
                        later.range.start = shift(later.range.start, delta);
                        later.range.end = shift(later.range.end, delta);
                    }
                }
                remaining_empty = edits.is_empty() || total_edits == 0;
                (!remaining_empty).then(|| proposal.action.clone())
            } else {
                None
            }
        };

        if remaining_empty {
            let _ = self.proposals.remove(id);
            self.proposals.resolve(
                id,
                crate::history::ProposalState::Accepted,
                DecisionActor::Human,
                Some(outcome.review_summary()),
            );
            self.tidy();
            return Ok((outcome, true));
        }
        if let Some(action) = next_action {
            let review = {
                let mut gate = DocGate::new(
                    &mut self.workspace,
                    &mut self.ledger,
                    &mut self.cache,
                    &*self.export,
                );
                crate::proposal::ProposalReview::capture(&mut gate, &action)?
            };
            if let Some(proposal) = self.proposals.get_mut(id) {
                proposal.review = review;
            }
            self.proposals.bump_generation();
        }
        self.tidy();
        Ok((outcome, false))
    }
}
