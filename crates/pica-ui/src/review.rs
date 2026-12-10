//! Agent Review Center (`agent_review` plugin) for `pica-ui`.
//!
//! Wraps [`pica_workbench::ReviewSession`], [`pica_workbench::PanelGate`], and
//! [`rune_kit::diff::DiffState`] to present pending Live-Attached MCP proposals
//! with a Unified/Split Myers diff view (word-level highlights and Markdown
//! syntax coloring). Document text always remains in `pica-buffer::Rope` /
//! `DocumentSession`; only the current bounded [`ProposalPreviewPage`] is held.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, Sender};

use pica_buffer::BufferOffset;
use pica_export::CancelToken;
use pica_mcp::{
    DecisionActor, ExportApprovalResult, McpError, McpServer, PreviewHunk, PreviewStatus,
    ProposalAction, ProposalId, ProposalManifest, ProposalOutcome, ProposalPreviewPage,
    ProposalState, ReviewDecision,
};
use pica_workbench::{PanelGate, ReviewError, ReviewSession};
use rune::{Cursor, El, ScrollSpec, TextStyle, Tx, Waker, col, el, row, spacer, text};
use rune_kit::diff::{DiffMode, DiffState, DiffView, FileDiff};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Kit, Loader, ScrollBar as _,
    SegmentedControl,
};

use crate::i18n::{SIMPLIFIED_CHINESE, current_locale, text as i18n_text, tr};
use crate::theme::WorkbenchTheme;

/// Root element key for the Agent Review Center page.
pub(crate) const REVIEW_PAGE_KEY: &str = "agent-review-page";
/// Element key for the pending proposal list column.
pub(crate) const REVIEW_LIST_KEY: &str = "agent-proposals";
/// Element key for the Rune `DiffView` inside the detail pane.
pub(crate) const REVIEW_DIFF_KEY: &str = "agent-review-diff";

/// Host effects emitted by the Agent Review Center.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ReviewAction {
    /// A proposal was accepted or rejected; host should refresh tabs and announce it.
    Resolved {
        id: ProposalId,
        outcome: Option<ProposalOutcome>,
    },
    /// Opens a Ready hunk's exact workspace path and UTF-8 range (triggers 5 s Agent highlight).
    RevealHunk {
        client: String,
        path: String,
        range: Range<BufferOffset>,
    },
    /// Informational or error notice for the workbench status/toast host.
    Notice(String),
}

/// Interactive UI commands dispatched from [`view`] into [`ReviewState::handle_command`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ReviewCommand {
    /// Select a pending proposal and load its first exact preview page.
    Select(ProposalId),
    /// Load the previous exact page through bounded cursor history.
    PreviousPage,
    /// Load the next exact page using the hash-bound continuation cursor.
    NextPage,
    /// Accept the proposal (spawns background worker for exports, applies edits immediately).
    Accept(ProposalId),
    /// Reject the proposal without modifying document text or disk files.
    Reject(ProposalId),
    /// Accept every currently ready non-export pending proposal in one batch.
    AcceptAll,
    /// Reject every pending proposal in one batch without modifying files.
    RejectAll,
    /// Jump to a Ready hunk by index within the current [`ProposalPreviewPage`].
    RevealHunk(usize),
    /// Switch the Myers diff viewer between Unified and Split layouts.
    SetDiffMode(DiffMode),
    /// Toggle soft line wrapping in the Myers diff viewer.
    ToggleDiffWrap,
    /// Expand or collapse technical metadata (proposal ID, plan hash, revisions).
    ToggleTechnicalDetails,
    /// Dismiss the last rename-update reference summary banner.
    DismissRenameSummary,
}

/// Summary of referencing-document updates after accepting a rename proposal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RenameUpdateSummary {
    /// Source path before the move.
    pub from: String,
    /// Target path after the move.
    pub to: String,
    /// Total planned referencing documents.
    pub total: usize,
    /// Referencing documents whose link edits committed cleanly.
    pub applied: usize,
    /// Referencing documents whose link edits failed to apply (`path`, reason).
    pub failed: Vec<(String, String)>,
    /// Referencing documents that committed in memory but failed to save (`path`, reason).
    pub save_failed: Vec<(String, String)>,
    /// Queued retry proposal for remaining failed link updates, if any.
    pub retry_id: Option<ProposalId>,
    /// Whether any referencing updates still remain unapplied.
    pub has_remaining: bool,
}

impl RenameUpdateSummary {
    /// Extracts a rename reference-update summary from `outcome`, if it was a rename.
    #[must_use]
    pub(crate) fn from_outcome(outcome: &ProposalOutcome) -> Option<Self> {
        let ProposalOutcome::Renamed {
            from,
            to,
            updates,
            remaining,
            retry,
        } = outcome
        else {
            return None;
        };
        let mut applied = 0usize;
        let mut failed = Vec::new();
        let mut save_failed = Vec::new();
        for update in updates {
            if let Some(error) = &update.apply_error {
                failed.push((update.path.as_str().to_owned(), error.to_string()));
            } else {
                applied += 1;
                if let Some(error) = &update.save_error {
                    save_failed.push((update.path.as_str().to_owned(), error.to_string()));
                }
            }
        }
        Some(Self {
            from: from.as_str().to_owned(),
            to: to.as_str().to_owned(),
            total: updates.len(),
            applied,
            failed,
            save_failed,
            retry_id: *retry,
            has_remaining: remaining.is_some(),
        })
    }
}

/// Human-readable notice naming reference updates that failed after a rename moved the file.
#[must_use]
pub(crate) fn partial_rename_notice(outcome: &ProposalOutcome) -> Option<String> {
    let ProposalOutcome::Renamed {
        updates,
        remaining: Some(_),
        ..
    } = outcome
    else {
        return None;
    };
    let failed: Vec<&str> = updates
        .iter()
        .filter(|u| u.apply_error.is_some())
        .map(|u| u.path.as_str())
        .collect();
    let args = [
        ("failed".to_owned(), failed.len().to_string()),
        ("total".to_owned(), updates.len().to_string()),
        ("paths".to_owned(), failed.join(", ")),
    ];
    Some(i18n_text(
        "review.rename_partial",
        &args,
        &format!(
            "Moved, but {} of {} link updates failed: {}",
            failed.len(),
            updates.len(),
            failed.join(", ")
        ),
    ))
}

/// Warning shown when a rename plan could not scan some Markdown files.
#[must_use]
pub(crate) fn skipped_rename_notice(manifest: &ProposalManifest) -> Option<String> {
    if manifest.skipped.is_empty() {
        return None;
    }
    let paths = manifest.skipped.join(", ");
    Some(i18n_text(
        "review.rename_skipped",
        &[("paths".to_owned(), paths.clone())],
        &format!("Links in unreadable files are not updated: {paths}"),
    ))
}

/// Converts each [`PreviewHunk`] in `page` into a Myers [`FileDiff`] with word-level
/// change spans and path-driven Markdown syntax highlighting.
#[must_use]
pub(crate) fn file_diffs_for_page(page: &ProposalPreviewPage) -> Vec<FileDiff> {
    page.hunks
        .iter()
        .map(|hunk| {
            let before_start = hunk.before_offset.get();
            let after_start = hunk.after_offset.get();
            if hunk.before_complete && before_start == 0 && hunk.before.is_empty() {
                FileDiff::between(None, Some(hunk.path.clone()), "", &hunk.after)
            } else if hunk.after_complete && after_start == 0 && hunk.after.is_empty() {
                FileDiff::between(Some(hunk.path.clone()), None, &hunk.before, "")
            } else {
                FileDiff::from_texts(hunk.path.clone(), &hunk.before, &hunk.after)
            }
        })
        .collect()
}

struct CompletedExportApproval {
    id: ProposalId,
    cancel: CancelToken,
    result: ExportApprovalResult,
}

/// Main-pane Agent Review Center state wrapping [`ReviewSession`], [`PanelGate`],
/// and [`DiffState`].
pub(crate) struct ReviewState {
    enabled: bool,
    gate: PanelGate,
    review: ReviewSession,
    diff: DiffState,
    manifests: Vec<ProposalManifest>,
    pending_badge: usize,
    recent_decisions: Vec<ReviewDecision>,
    selected: Option<ProposalId>,
    selected_base_revision: Option<u64>,
    exporting: HashSet<ProposalId>,
    export_cancels: HashMap<ProposalId, CancelToken>,
    export_tx: Sender<CompletedExportApproval>,
    export_rx: Receiver<CompletedExportApproval>,
    waker: Option<Waker>,
    technical_details: bool,
    error: Option<String>,
    last_server_error: Option<String>,
    rename_summary: Option<RenameUpdateSummary>,
}

impl Default for ReviewState {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for ReviewState {
    fn drop(&mut self) {
        self.cancel_all_exports();
    }
}

impl ReviewState {
    /// Creates a hidden Agent Review Center with `agent_review` enabled by default.
    #[must_use]
    pub(crate) fn new() -> Self {
        let (export_tx, export_rx) = mpsc::channel();
        Self {
            enabled: true,
            gate: PanelGate::with_visible(false),
            review: ReviewSession::default(),
            diff: DiffState::default(),
            manifests: Vec::new(),
            pending_badge: 0,
            recent_decisions: Vec::new(),
            selected: None,
            selected_base_revision: None,
            exporting: HashSet::new(),
            export_cancels: HashMap::new(),
            export_tx,
            export_rx,
            waker: None,
            technical_details: false,
            error: None,
            last_server_error: None,
            rename_summary: None,
        }
    }

    /// Attaches the Rune runtime waker so background export approvals wake [`Self::poll`].
    pub(crate) fn install_waker(&mut self, waker: Waker) {
        self.waker = Some(waker);
    }

    /// Whether the `agent_review` plugin is enabled.
    #[must_use]
    pub(crate) fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Toggles plugin activation; disabling cancels in-flight exports and clears review state.
    pub(crate) fn set_enabled(&mut self, enabled: bool) {
        if self.enabled != enabled {
            self.enabled = enabled;
            if !enabled {
                self.stop_review();
            }
        }
    }

    /// Cancels every background export approval and clears cached review state.
    pub(crate) fn stop_review(&mut self) {
        self.cancel_all_exports();
        self.manifests.clear();
        self.pending_badge = 0;
        self.recent_decisions.clear();
        self.selected = None;
        self.selected_base_revision = None;
        self.review = ReviewSession::default();
        self.diff.set_files(Vec::new());
        self.error = None;
        self.last_server_error = None;
        self.rename_summary = None;
    }

    /// Whether the Agent Review page is currently visible on screen.
    #[must_use]
    pub(crate) fn is_visible(&self) -> bool {
        self.gate.is_visible()
    }

    /// How many times the proposal list was reloaded via [`PanelGate`].
    #[must_use]
    pub(crate) fn refreshes(&self) -> usize {
        self.gate.runs()
    }

    /// Shows or hides the Agent Review page, catching up pending changes on show.
    pub(crate) fn set_visible(&mut self, visible: bool, server: &mut McpServer) {
        let was_visible = self.gate.is_visible();
        let caught_up = self.gate.set_visible(visible).is_some();
        if self.enabled && (caught_up || (visible && !was_visible && self.gate.runs() == 0)) {
            self.refresh(server);
        }
    }

    /// Notifies the panel that proposals or open documents changed. Keeps
    /// [`Self::pending_count`] live while gating full reloads behind [`PanelGate`].
    pub(crate) fn notify_changed(&mut self, server: &mut McpServer) {
        if !self.enabled {
            self.pending_badge = 0;
            return;
        }
        self.pending_badge = server.proposals().count();
        if self.gate.admit(None, None) {
            self.refresh(server);
        }
    }

    /// Pending proposal count for the status-bar badge (`0` when plugin is disabled).
    #[must_use]
    pub(crate) fn pending_count(&self) -> usize {
        if self.enabled { self.pending_badge } else { 0 }
    }

    /// Pending proposal manifests, oldest first.
    #[must_use]
    pub(crate) fn manifests(&self) -> &[ProposalManifest] {
        &self.manifests
    }

    /// Recent review decision receipts, newest first.
    #[must_use]
    pub(crate) fn recent_decisions(&self) -> &[ReviewDecision] {
        &self.recent_decisions
    }

    /// Currently selected proposal identifier.
    #[must_use]
    pub(crate) fn selected(&self) -> Option<ProposalId> {
        self.selected
    }

    /// Bounded sequential review state for the selected proposal.
    #[must_use]
    pub(crate) fn review_session(&self) -> &ReviewSession {
        &self.review
    }

    /// Rune diff state backing the Unified/Split Myers diff view.
    #[must_use]
    pub(crate) fn diff_state(&self) -> &DiffState {
        &self.diff
    }

    /// Mutable Rune diff state for [`DiffView`] callbacks and mode toggles.
    pub(crate) fn diff_state_mut(&mut self) -> &mut DiffState {
        &mut self.diff
    }

    /// Whether technical details (proposal ID, plan hash, revisions) are expanded.
    #[must_use]
    pub(crate) fn technical_details(&self) -> bool {
        self.technical_details
    }

    /// Whether `id` currently has a background export approval worker running.
    #[must_use]
    pub(crate) fn is_exporting(&self, id: ProposalId) -> bool {
        self.exporting.contains(&id)
    }

    /// Latest local or server-recorded error text, if any.
    #[must_use]
    pub(crate) fn error(&self) -> Option<&str> {
        self.error.as_deref().or(self.last_server_error.as_deref())
    }

    /// Latest rename-update reference summary, if present.
    #[must_use]
    pub(crate) fn rename_summary(&self) -> Option<&RenameUpdateSummary> {
        self.rename_summary.as_ref()
    }

    /// Whether Accept is currently disabled for the selected proposal.
    #[must_use]
    pub(crate) fn accept_disabled(&self) -> bool {
        !self.enabled
            || self.selected.is_none()
            || self.selected.is_some_and(|id| self.exporting.contains(&id))
            || self.accept_block_reason().is_some()
    }

    /// Localized reason Accept is blocked (stale revision or incomplete sequential review).
    #[must_use]
    pub(crate) fn accept_block_reason(&self) -> Option<String> {
        let id = self.selected?;
        let manifest = self.manifests.iter().find(|m| m.id == id)?;
        if matches!(manifest.status, PreviewStatus::Stale { .. }) {
            return Some(tr("review.stale_reason"));
        }
        if !self.review.is_complete_for(id, &manifest.plan_hash) {
            return Some(tr("review.incomplete"));
        }
        None
    }

    /// Reloads pending manifests and recent decisions while preserving same-plan
    /// pagination progress. Switching proposals or observing a new plan hash resets cursors.
    pub(crate) fn refresh(&mut self, server: &mut McpServer) {
        if !self.enabled {
            return;
        }
        self.gate.ran();
        self.recent_decisions = server.recent_review_decisions(5);
        let manifests = server.review_manifests();
        self.pending_badge = manifests.len();
        let selected = self
            .selected
            .filter(|id| manifests.iter().any(|m| m.id == *id))
            .or_else(|| manifests.first().map(|m| m.id));
        let manifest = selected.and_then(|id| manifests.iter().find(|m| m.id == id));
        let plan_changed = selected != self.selected
            || manifest.is_some_and(|m| {
                self.review
                    .page()
                    .is_none_or(|p| p.manifest.id != m.id || p.manifest.plan_hash != m.plan_hash)
            });
        self.manifests = manifests;
        self.selected = selected;
        self.selected_base_revision = selected.and_then(|id| base_revision_of(server, id));
        if selected.is_none() {
            self.review = ReviewSession::default();
            self.diff.set_files(Vec::new());
            self.last_server_error = None;
        } else if plan_changed {
            self.review = ReviewSession::default();
            self.load_selected(server);
            self.last_server_error = selected
                .and_then(|id| server.review_error(id))
                .map(str::to_owned);
        } else if let Some(m) = self.manifests.iter().find(|m| Some(m.id) == self.selected) {
            self.review.update_manifest(m);
            self.last_server_error = selected
                .and_then(|id| server.review_error(id))
                .map(str::to_owned);
        }
    }

    /// Selects `id` and starts its exact sequential review at page one.
    pub(crate) fn select(&mut self, id: ProposalId, server: &mut McpServer) {
        if !self.enabled || !self.manifests.iter().any(|m| m.id == id) {
            return;
        }
        if self.selected == Some(id) && self.review.page().is_some() {
            return;
        }
        self.selected = Some(id);
        self.selected_base_revision = base_revision_of(server, id);
        self.review = ReviewSession::default();
        self.error = None;
        self.last_server_error = server.review_error(id).map(str::to_owned);
        self.load_selected(server);
    }

    /// Advances to the next exact preview page using the hash-bound continuation cursor.
    pub(crate) fn next_page(&mut self, server: &mut McpServer) -> Result<(), McpError> {
        let (Some(id), Some(cursor)) = (self.selected, self.review.next_cursor()) else {
            return Ok(());
        };
        match server.review_preview_page(id, Some(&cursor)) {
            Ok(page) => {
                self.review.advance(page);
                self.error = None;
                self.sync_diff();
                Ok(())
            }
            Err(error) => {
                self.error = Some(error.to_string());
                Err(error)
            }
        }
    }

    /// Navigates to the previous exact preview page through bounded cursor history.
    pub(crate) fn previous_page(&mut self, server: &mut McpServer) -> Result<(), McpError> {
        let (Some(id), Some(cursor)) = (self.selected, self.review.previous_cursor()) else {
            return Ok(());
        };
        match server.review_preview_page(id, cursor.as_deref()) {
            Ok(page) => {
                self.review.go_back(page);
                self.error = None;
                self.sync_diff();
                Ok(())
            }
            Err(error) => {
                self.error = Some(error.to_string());
                Err(error)
            }
        }
    }

    /// Accepts `id` only after [`ReviewSession::is_complete_for`] holds for its exact plan hash.
    pub(crate) fn accept(
        &mut self,
        id: ProposalId,
        server: &mut McpServer,
    ) -> Result<ProposalOutcome, ReviewError> {
        let hash = self
            .manifests
            .iter()
            .find(|m| m.id == id)
            .map(|m| m.plan_hash.clone())
            .ok_or(ReviewError::from(McpError::ProposalNotFound(id)))?;
        self.accept_with_hash(id, &hash, server)
    }

    /// Accepts `id` with an explicit `expected_plan_hash` through sequential, stale, and hash gates.
    pub(crate) fn accept_with_hash(
        &mut self,
        id: ProposalId,
        expected_plan_hash: &str,
        server: &mut McpServer,
    ) -> Result<ProposalOutcome, ReviewError> {
        verify_review(server, id, expected_plan_hash, &self.review)?;
        let result = server
            .accept_proposal(id, expected_plan_hash)
            .map_err(ReviewError::from);
        let summary = result
            .as_ref()
            .ok()
            .and_then(RenameUpdateSummary::from_outcome);
        let partial = result.as_ref().ok().and_then(partial_rename_notice);
        self.error = result.as_ref().err().map(review_error_text);
        self.refresh(server);
        if let Some(summary) = summary {
            self.rename_summary = Some(summary);
        }
        if result.is_ok() {
            self.error = partial;
        }
        result
    }

    /// Accepts `id`, routing export proposals through a background worker guarded
    /// per proposal by [`Self::is_exporting`] and non-export proposals synchronously.
    pub(crate) fn start_accept(
        &mut self,
        id: ProposalId,
        server: &mut McpServer,
    ) -> Vec<ReviewAction> {
        if !self.enabled || self.exporting.contains(&id) {
            return Vec::new();
        }
        let Some(hash) = self
            .manifests
            .iter()
            .find(|m| m.id == id)
            .map(|m| m.plan_hash.clone())
        else {
            let msg = review_error_text(&ReviewError::from(McpError::ProposalNotFound(id)));
            self.error = Some(msg.clone());
            return vec![ReviewAction::Notice(msg)];
        };
        if let Err(err) = verify_review(server, id, &hash, &self.review) {
            let msg = review_error_text(&err);
            self.error = Some(msg.clone());
            self.refresh(server);
            return vec![ReviewAction::Notice(msg)];
        }
        let job = match server.prepare_export_approval(id, &hash) {
            Ok(Some(job)) => job,
            Ok(None) => {
                return match self.accept_with_hash(id, &hash, server) {
                    Ok(outcome) => {
                        let mut actions = Vec::new();
                        if let Some(partial) = partial_rename_notice(&outcome) {
                            actions.push(ReviewAction::Notice(partial));
                        }
                        actions.push(ReviewAction::Resolved {
                            id,
                            outcome: Some(outcome),
                        });
                        actions
                    }
                    Err(err) => vec![ReviewAction::Notice(review_error_text(&err))],
                };
            }
            Err(err) => {
                let msg = review_error_text(&ReviewError::from(err));
                self.error = Some(msg.clone());
                self.refresh(server);
                return vec![ReviewAction::Notice(msg)];
            }
        };
        let cancel = CancelToken::new();
        let (stop, tx, waker) = (cancel.clone(), self.export_tx.clone(), self.waker.clone());
        self.exporting.insert(id);
        self.export_cancels.insert(id, cancel);
        if let Err(err) = rune::task::spawn(format!("pica-review-export-{}", id.get()), move || {
            let result = job.run(&stop);
            let _ = tx.send(CompletedExportApproval {
                id,
                cancel: stop,
                result,
            });
            if let Some(wake) = waker {
                wake();
            }
        }) {
            self.exporting.remove(&id);
            self.export_cancels.remove(&id);
            let msg = err.to_string();
            self.error = Some(msg.clone());
            return vec![ReviewAction::Notice(msg)];
        }
        self.error = None;
        Vec::new()
    }

    /// Cancels an in-flight background export approval for `id`, discarding its staged artifact.
    pub(crate) fn cancel_export(&mut self, id: ProposalId) -> bool {
        if let Some(cancel) = self.export_cancels.remove(&id) {
            cancel.cancel();
            self.exporting.remove(&id);
            true
        } else {
            false
        }
    }

    /// Cancels every in-flight background export approval.
    pub(crate) fn cancel_all_exports(&mut self) {
        for (_, cancel) in self.export_cancels.drain() {
            cancel.cancel();
        }
        self.exporting.clear();
    }

    /// Polls finished background export-approval workers on the UI thread and
    /// publishes non-cancelled artifacts via [`McpServer::complete_export_approval`].
    pub(crate) fn poll(&mut self, server: &mut McpServer) -> Vec<ReviewAction> {
        let mut actions = Vec::new();
        while let Ok(done) = self.export_rx.try_recv() {
            self.exporting.remove(&done.id);
            self.export_cancels.remove(&done.id);
            if !self.enabled || done.cancel.is_cancelled() {
                continue;
            }
            match server.complete_export_approval(done.result) {
                Ok(outcome) => {
                    self.error = None;
                    self.refresh(server);
                    actions.push(ReviewAction::Resolved {
                        id: done.id,
                        outcome: Some(outcome),
                    });
                }
                Err(err) => {
                    let msg = review_error_text(&ReviewError::from(err));
                    self.error = Some(msg.clone());
                    self.refresh(server);
                    actions.push(ReviewAction::Notice(msg));
                }
            }
        }
        actions
    }

    /// Rejects `id` without modifying text or writing files. Always available when stale/incomplete.
    pub(crate) fn reject(
        &mut self,
        id: ProposalId,
        server: &mut McpServer,
    ) -> Result<(), McpError> {
        let _ = self.cancel_export(id);
        let result = server.reject_proposal(id);
        self.error = result.as_ref().err().map(ToString::to_string);
        self.refresh(server);
        result
    }

    /// Builds a [`ReviewAction::RevealHunk`] for a Ready hunk. Stale offsets are never reinterpreted.
    pub(crate) fn reveal_hunk(
        &mut self,
        index: usize,
        server: &mut McpServer,
    ) -> Option<ReviewAction> {
        let id = self.selected?;
        let manifest = server.review_manifests().into_iter().find(|m| m.id == id)?;
        if !matches!(manifest.status, PreviewStatus::Ready) {
            self.error = Some(tr("review.navigation_stale"));
            self.refresh(server);
            return None;
        }
        let hunk = self.review.page()?.hunks.get(index)?.clone();
        let path = match server.workspace().resolve(&hunk.path) {
            Ok(path) => path,
            Err(error) => {
                self.error = Some(error.to_string());
                return None;
            }
        };
        let start = hunk.start + hunk.before_offset.get();
        let range = start..start + hunk.before.len();
        self.error = None;
        Some(ReviewAction::RevealHunk {
            client: manifest.client,
            path: path.as_str().to_owned(),
            range,
        })
    }

    /// Executes a UI [`ReviewCommand`] against `server` and returns emitted actions.
    pub(crate) fn handle_command(
        &mut self,
        command: ReviewCommand,
        server: &mut McpServer,
    ) -> Vec<ReviewAction> {
        match command {
            ReviewCommand::Select(id) => {
                self.select(id, server);
                Vec::new()
            }
            ReviewCommand::PreviousPage => self
                .previous_page(server)
                .err()
                .map(|e| ReviewAction::Notice(e.to_string()))
                .into_iter()
                .collect(),
            ReviewCommand::NextPage => self
                .next_page(server)
                .err()
                .map(|e| ReviewAction::Notice(e.to_string()))
                .into_iter()
                .collect(),
            ReviewCommand::Accept(id) => self.start_accept(id, server),
            ReviewCommand::Reject(id) => match self.reject(id, server) {
                Ok(()) => vec![ReviewAction::Resolved { id, outcome: None }],
                Err(err) => vec![ReviewAction::Notice(err.to_string())],
            },
            ReviewCommand::AcceptAll => {
                if !self.enabled {
                    return Vec::new();
                }
                let ids: Vec<(ProposalId, String)> = self
                    .manifests
                    .iter()
                    .map(|m| (m.id, m.plan_hash.clone()))
                    .collect();
                let mut actions = Vec::new();
                for (id, hash) in ids {
                    if self.exporting.contains(&id) {
                        continue;
                    }
                    match server.accept_proposal(id, &hash) {
                        Ok(outcome) => {
                            if let Some(partial) = partial_rename_notice(&outcome) {
                                actions.push(ReviewAction::Notice(partial));
                            }
                            actions.push(ReviewAction::Resolved {
                                id,
                                outcome: Some(outcome),
                            });
                        }
                        Err(err) => {
                            actions.push(ReviewAction::Notice(review_error_text(
                                &ReviewError::from(err),
                            )));
                        }
                    }
                }
                self.refresh(server);
                actions
            }
            ReviewCommand::RejectAll => {
                if !self.enabled {
                    return Vec::new();
                }
                let ids: Vec<ProposalId> = self.manifests.iter().map(|m| m.id).collect();
                let mut actions = Vec::new();
                for id in ids {
                    match self.reject(id, server) {
                        Ok(()) => actions.push(ReviewAction::Resolved { id, outcome: None }),
                        Err(err) => actions.push(ReviewAction::Notice(err.to_string())),
                    }
                }
                actions
            }
            ReviewCommand::RevealHunk(index) => {
                self.reveal_hunk(index, server).into_iter().collect()
            }
            ReviewCommand::SetDiffMode(mode) => {
                self.diff.set_mode(mode);
                Vec::new()
            }
            ReviewCommand::ToggleDiffWrap => {
                let w = !self.diff.wrap();
                self.diff.set_wrap(w);
                Vec::new()
            }
            ReviewCommand::ToggleTechnicalDetails => {
                self.technical_details = !self.technical_details;
                Vec::new()
            }
            ReviewCommand::DismissRenameSummary => {
                self.rename_summary = None;
                Vec::new()
            }
        }
    }

    fn load_selected(&mut self, server: &mut McpServer) {
        let Some(id) = self.selected else {
            self.diff.set_files(Vec::new());
            return;
        };
        match server.review_preview_page(id, None) {
            Ok(page) => {
                self.review.start(page);
                self.sync_diff();
            }
            Err(error) => {
                self.error = Some(error.to_string());
                self.diff.set_files(Vec::new());
            }
        }
    }

    fn sync_diff(&mut self) {
        let files = self
            .review
            .page()
            .map(file_diffs_for_page)
            .unwrap_or_default();
        self.diff.set_files(files);
    }
}

fn verify_review(
    server: &mut McpServer,
    id: ProposalId,
    expected_plan_hash: &str,
    review: &ReviewSession,
) -> Result<(), ReviewError> {
    let manifest = server
        .review_manifests()
        .into_iter()
        .find(|m| m.id == id)
        .ok_or(McpError::ProposalNotFound(id))?;
    if manifest.plan_hash != expected_plan_hash {
        return Err(McpError::PlanHashMismatch(id).into());
    }
    if matches!(manifest.status, PreviewStatus::Stale { .. }) {
        return Err(ReviewError::Stale(id));
    }
    if !review.is_complete_for(id, expected_plan_hash) {
        return Err(ReviewError::ReviewIncomplete(id));
    }
    Ok(())
}

fn base_revision_of(server: &McpServer, id: ProposalId) -> Option<u64> {
    match &server.proposals().find(|p| p.id == id)?.action {
        ProposalAction::Edits { base_revision, .. } => Some(base_revision.get()),
        ProposalAction::Export(action) => Some(action.base_revision.get()),
        ProposalAction::Create { .. } | ProposalAction::Rename { .. } => None,
    }
}

fn review_error_text(error: &ReviewError) -> String {
    match error {
        ReviewError::ReviewIncomplete(_) => tr("review.incomplete"),
        ReviewError::Stale(_) => tr("review.stale_reason"),
        ReviewError::Mcp(error) => error.to_string(),
    }
}

fn status_badge(status: &PreviewStatus) -> (String, BadgeVariant) {
    match status {
        PreviewStatus::Ready => (tr("review.ready"), BadgeVariant::Success),
        PreviewStatus::Stale { .. } => (tr("review.stale"), BadgeVariant::Warning),
        PreviewStatus::FileOperation => (tr("review.file_operation"), BadgeVariant::Subtle),
    }
}

fn diff_mode_labels() -> [String; 2] {
    if current_locale() == SIMPLIFIED_CHINESE {
        ["统一".to_owned(), "分栏".to_owned()]
    } else {
        ["Unified".to_owned(), "Split".to_owned()]
    }
}

fn wrap_label() -> &'static str {
    if current_locale() == SIMPLIFIED_CHINESE {
        "自动换行"
    } else {
        "Wrap"
    }
}

/// Builds the Rune-native Agent Review Center main-pane page.
pub(crate) fn view<S: 'static>(
    state: &S,
    theme: WorkbenchTheme,
    get: impl Fn(&S) -> &ReviewState + Clone + 'static,
    get_mut: impl Fn(&mut S) -> &mut ReviewState + Clone + 'static,
    on_command: impl Fn(&mut S, ReviewCommand, &mut Tx) + Clone + 'static,
) -> El {
    let kit = Rc::new(theme.kit());
    let panel = get(state);
    let pending = panel.pending_count();
    let title = i18n_text(
        "review.title",
        &[("count".to_owned(), pending.to_string())],
        &format!("Agent review · {pending} pending"),
    );

    let mut header_row = row()
        .w_full()
        .items_center()
        .gap(8.0)
        .child(
            text(title)
                .font(TextStyle::new(18.0, 600.0).lh(24.0))
                .color(theme.ink),
        )
        .child(
            Badge::new(pending.to_string())
                .variant(if pending > 0 {
                    BadgeVariant::Accent
                } else {
                    BadgeVariant::Neutral
                })
                .mono()
                .build(&kit)
                .key("agent-review-pending-badge"),
        )
        .child(spacer());
    if pending > 0 {
        let on_reject_all = on_command.clone();
        let on_accept_all = on_command.clone();
        header_row = header_row
            .child(
                Button::new(tr("review.reject_all"))
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press_tx(move |s, tx| on_reject_all(s, ReviewCommand::RejectAll, tx))
                    .build(&kit)
                    .key("agent-review-reject-all"),
            )
            .child(
                Button::new(tr("review.accept_all"))
                    .variant(ButtonVariant::Submit)
                    .control_size(ControlSize::Small)
                    .on_press_tx(move |s, tx| on_accept_all(s, ReviewCommand::AcceptAll, tx))
                    .build(&kit)
                    .key("agent-review-accept-all"),
            );
    }

    let header = col()
        .key("agent-review-header")
        .w_full()
        .px(20.0)
        .py(14.0)
        .gap(6.0)
        .fill(theme.paper)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule)
        .child(header_row)
        .child(
            text(tr("review.page_description"))
                .font(theme.detail)
                .color(theme.muted)
                .wrap_anywhere(),
        );

    let mut page = col()
        .key(REVIEW_PAGE_KEY)
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .fill(theme.canvas)
        .child(header);

    if let Some(error) = panel.error() {
        page = page.child(
            row()
                .key("agent-review-error")
                .w_full()
                .px(20.0)
                .py(10.0)
                .fill(theme.error.alpha(if theme.dark { 0.16 } else { 0.10 }))
                .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule)
                .child(
                    text(error.to_owned())
                        .font(theme.detail)
                        .color(theme.error)
                        .wrap_anywhere(),
                ),
        );
    }

    if let Some(summary) = panel.rename_summary() {
        page = page.child(render_rename_summary(
            summary,
            theme,
            &kit,
            on_command.clone(),
        ));
    }

    if panel.manifests.is_empty() {
        let mut empty = col()
            .key("agent-review-empty")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .px(20.0)
            .py(20.0)
            .gap(16.0)
            .scroll(ScrollSpec {
                stick_bottom: false,
            });
        if panel.recent_decisions.is_empty() {
            empty = empty.center();
        }
        empty = empty.child(
            text(tr("review.empty"))
                .font(theme.ui)
                .color(theme.muted)
                .wrap_anywhere(),
        );
        if !panel.recent_decisions.is_empty() {
            empty = empty.child(render_decisions(&panel.recent_decisions, theme, &kit));
        }
        return page.child(empty.scroll_bar(&kit));
    }

    let list_col = render_proposal_list(panel, theme, &kit, on_command.clone());
    let detail_col = render_detail_pane(state, panel, theme, &kit, get, get_mut, on_command);
    page.child(
        row()
            .key("agent-review-body")
            .w_full()
            .grow(1.0)
            .min_w(0.0)
            .min_h(0.0)
            .child(list_col)
            .child(detail_col),
    )
}

fn render_rename_summary<S: 'static>(
    summary: &RenameUpdateSummary,
    theme: WorkbenchTheme,
    kit: &Kit,
    on_command: impl Fn(&mut S, ReviewCommand, &mut Tx) + Clone + 'static,
) -> El {
    let tone = if summary.has_remaining || !summary.save_failed.is_empty() {
        theme.warning
    } else {
        theme.saved
    };
    let mut card = col()
        .key("agent-rename-summary")
        .w_full()
        .px(20.0)
        .py(10.0)
        .gap(4.0)
        .fill(tone.alpha(if theme.dark { 0.14 } else { 0.08 }))
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule)
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(
                    text(format!(
                        "{} → {} ({}/{})",
                        summary.from, summary.to, summary.applied, summary.total
                    ))
                    .font(theme.ui)
                    .color(tone)
                    .truncate()
                    .shrink(),
                )
                .child(
                    Button::new(tr("components.close"))
                        .variant(ButtonVariant::GhostMuted)
                        .control_size(ControlSize::Small)
                        .on_press_tx(move |s: &mut S, tx| {
                            on_command(s, ReviewCommand::DismissRenameSummary, tx)
                        })
                        .build(kit)
                        .key("agent-rename-summary-close"),
                ),
        );
    for (idx, (path, err)) in summary.failed.iter().enumerate() {
        card = card.child(
            text(format!("{path}: {err}"))
                .key(format!("rename-failed-{idx}"))
                .font(theme.detail)
                .color(theme.error)
                .wrap_anywhere(),
        );
    }
    for (idx, (path, err)) in summary.save_failed.iter().enumerate() {
        card = card.child(
            text(format!("{path}: {err}"))
                .key(format!("rename-save-failed-{idx}"))
                .font(theme.detail)
                .color(theme.warning)
                .wrap_anywhere(),
        );
    }
    if let Some(retry_id) = summary.retry_id {
        card = card.child(
            text(format!("#{}", retry_id.get()))
                .key("rename-retry-id")
                .font(theme.detail)
                .color(theme.muted),
        );
    }
    card
}

fn render_proposal_list<S: 'static>(
    panel: &ReviewState,
    theme: WorkbenchTheme,
    kit: &Kit,
    on_command: impl Fn(&mut S, ReviewCommand, &mut Tx) + Clone + 'static,
) -> El {
    let mut list = col()
        .key(REVIEW_LIST_KEY)
        .w(300.0)
        .h_full()
        .min_h(0.0)
        .pl(10.0)
        .pr(14.0)
        .py(10.0)
        .gap(8.0)
        .fill(theme.canvas)
        .border_sides([0.0, 1.0, 0.0, 0.0], theme.rule)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });

    for manifest in &panel.manifests {
        let id = manifest.id;
        let active = panel.selected == Some(id);
        let (status_label, status_var) = status_badge(&manifest.status);
        let cmd = on_command.clone();
        let client_kind = i18n_text(
            "review.client_kind",
            &[
                ("client".to_owned(), manifest.client.clone()),
                ("kind".to_owned(), manifest.kind.to_owned()),
            ],
            &format!("{} · {}", manifest.client, manifest.kind),
        );
        let counts = i18n_text(
            "review.files_edits",
            &[
                ("files".to_owned(), manifest.file_count.to_string()),
                ("edits".to_owned(), manifest.edit_count.to_string()),
            ],
            &format!(
                "{} files · {} edits",
                manifest.file_count, manifest.edit_count
            ),
        );
        list = list.child(
            col()
                .key(format!("agent-proposal-{}", id.get()))
                .role("button")
                .w_full()
                .px(12.0)
                .py(10.0)
                .gap(4.0)
                .radius(8.0)
                .fill(if active {
                    theme.active_tab
                } else {
                    theme.paper
                })
                .hover_fill(if active {
                    theme.active_tab
                } else {
                    theme.hover
                })
                .border(1.0, if active { theme.accent } else { theme.rule })
                .cursor(Cursor::Pointer)
                .on_press_tx(move |s: &mut S, tx| cmd(s, ReviewCommand::Select(id), tx))
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(6.0)
                        .child(
                            text(client_kind)
                                .font(theme.detail)
                                .color(theme.muted)
                                .truncate()
                                .shrink(),
                        )
                        .child(Badge::new(status_label).variant(status_var).build(kit)),
                )
                .child(
                    text(manifest.paths.join(", "))
                        .font(TextStyle::new(13.0, 600.0).lh(19.0))
                        .color(theme.ink)
                        .wrap_anywhere(),
                )
                .child(text(counts).font(theme.detail).color(theme.muted)),
        );
    }

    if !panel.recent_decisions.is_empty() {
        list = list.child(render_decisions(&panel.recent_decisions, theme, kit));
    }
    list.scroll_bar(kit)
}

#[allow(clippy::too_many_arguments)]
fn render_detail_pane<S: 'static>(
    state: &S,
    panel: &ReviewState,
    theme: WorkbenchTheme,
    kit: &Rc<Kit>,
    get: impl Fn(&S) -> &ReviewState + Clone + 'static,
    get_mut: impl Fn(&mut S) -> &mut ReviewState + Clone + 'static,
    on_command: impl Fn(&mut S, ReviewCommand, &mut Tx) + Clone + 'static,
) -> El {
    let Some(manifest) = panel
        .selected
        .and_then(|id| panel.manifests.iter().find(|m| m.id == id))
    else {
        return col().grow(1.0).min_w(0.0).min_h(0.0);
    };

    let id = manifest.id;
    let navigable = matches!(manifest.status, PreviewStatus::Ready);
    let (status_label, status_var) = status_badge(&manifest.status);
    let mode_labels = diff_mode_labels();
    let mode_idx = usize::from(panel.diff.mode() == DiffMode::Split);
    let (mode_cmd, wrap_cmd, tech_cmd) =
        (on_command.clone(), on_command.clone(), on_command.clone());

    let mut manifest_box = col()
        .key("agent-manifest")
        .w_full()
        .px(16.0)
        .py(10.0)
        .gap(6.0)
        .fill(theme.paper)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule)
        .child(
            row()
                .w_full()
                .flex_wrap()
                .items_center()
                .gap(8.0)
                .child(
                    text(i18n_text(
                        "review.paths",
                        &[("paths".to_owned(), manifest.paths.join(", "))],
                        &format!("Paths: {}", manifest.paths.join(", ")),
                    ))
                    .font(theme.ui)
                    .color(theme.ink)
                    .truncate()
                    .shrink(),
                )
                .child(Badge::new(status_label).variant(status_var).build(kit))
                .child(spacer())
                .child(
                    SegmentedControl::new(&mode_labels, Some(mode_idx))
                        .label("Diff mode")
                        .fit()
                        .on_pick(move |s: &mut S, idx, tx| {
                            let mode = if idx == 1 {
                                DiffMode::Split
                            } else {
                                DiffMode::Unified
                            };
                            mode_cmd(s, ReviewCommand::SetDiffMode(mode), tx);
                        })
                        .build(kit)
                        .key("agent-diff-mode"),
                )
                .child(
                    Button::new(wrap_label())
                        .variant(if panel.diff.wrap() {
                            ButtonVariant::Neutral
                        } else {
                            ButtonVariant::Ghost
                        })
                        .control_size(ControlSize::Small)
                        .on_press_tx(move |s: &mut S, tx| {
                            wrap_cmd(s, ReviewCommand::ToggleDiffWrap, tx)
                        })
                        .build(kit)
                        .key("agent-diff-wrap"),
                )
                .child(
                    Button::new(tr("workbench.tech"))
                        .variant(if panel.technical_details {
                            ButtonVariant::Neutral
                        } else {
                            ButtonVariant::Ghost
                        })
                        .control_size(ControlSize::Small)
                        .on_press_tx(move |s: &mut S, tx| {
                            tech_cmd(s, ReviewCommand::ToggleTechnicalDetails, tx)
                        })
                        .build(kit)
                        .key("review-technical"),
                ),
        );

    if let Some(skipped) = skipped_rename_notice(manifest) {
        manifest_box = manifest_box.child(
            text(skipped)
                .key("agent-rename-skipped")
                .font(theme.detail)
                .color(theme.warning)
                .wrap_anywhere(),
        );
    }

    if panel.technical_details {
        let hash_line = i18n_text(
            "review.plan_hash",
            &[("hash".to_owned(), manifest.plan_hash.clone())],
            &format!("Plan: {}", manifest.plan_hash),
        );
        let mut meta = format!("ID #{}", manifest.id.get());
        if let Some(base_rev) = panel.selected_base_revision {
            meta.push_str(&format!(" · base rev {base_rev}"));
        }
        if let PreviewStatus::Stale { current: Some(cur) } = manifest.status {
            meta.push_str(&format!(" · current rev {}", cur.get()));
        }
        manifest_box = manifest_box.child(
            col()
                .key("agent-technical-details")
                .w_full()
                .px(10.0)
                .py(8.0)
                .gap(4.0)
                .radius(6.0)
                .fill(theme.sunken)
                .child(text(meta).font(theme.detail.mono()).color(theme.muted))
                .child(
                    text(hash_line)
                        .font(theme.detail.mono())
                        .color(theme.muted)
                        .wrap_anywhere(),
                ),
        );
    }

    if let Some(reason) = panel.accept_block_reason() {
        manifest_box = manifest_box.child(
            text(reason)
                .key("agent-accept-reason")
                .font(theme.detail)
                .color(theme.warning)
                .wrap_anywhere(),
        );
    }

    let diff_area = if panel.diff.files().is_empty() {
        col()
            .key("agent-diff-empty")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .center()
            .px(24.0)
            .gap(6.0)
            .child(text(tr("git.diff_empty")).font(theme.ui).color(theme.muted))
            .child(
                text(manifest.paths.join(", "))
                    .font(theme.detail)
                    .color(theme.muted)
                    .wrap_anywhere(),
            )
    } else {
        let (diff_get, diff_mut, hdr_get, hdr_mut) = (get.clone(), get_mut.clone(), get, get_mut);
        let (hdr_cmd, hdr_kit) = (on_command.clone(), Rc::clone(kit));
        DiffView::new(
            move |s: &S| &diff_get(s).diff,
            move |s: &mut S| &mut diff_mut(s).diff,
        )
        .key(REVIEW_DIFF_KEY)
        .look(theme.diff_look())
        .scroll_bar(true)
        .header_height(58.0)
        .file_header(move |s: &S, file_idx: usize, collapsed: bool| {
            let st = hdr_get(s);
            let hunk = st.review.page().and_then(|p| p.hunks.get(file_idx));
            let file = st.diff.files().get(file_idx);
            let (toggle_mut, reveal_cmd) = (hdr_mut.clone(), hdr_cmd.clone());
            render_hunk_header(
                file_idx,
                collapsed,
                hunk,
                file,
                navigable,
                theme,
                &hdr_kit,
                move |s: &mut S| toggle_mut(s).diff.set_collapsed(file_idx, !collapsed),
                move |s: &mut S, tx| reveal_cmd(s, ReviewCommand::RevealHunk(file_idx), tx),
            )
        })
        .build(state, kit)
    };

    let (prev_cmd, next_cmd, reject_cmd, accept_cmd) = (
        on_command.clone(),
        on_command.clone(),
        on_command.clone(),
        on_command,
    );
    let page_num = panel.review.page_number().unwrap_or(1);
    let exporting = panel.is_exporting(id);

    let mut accept_btn = Button::new(tr("review.accept"))
        .variant(if exporting {
            ButtonVariant::Loading
        } else {
            ButtonVariant::Contrast
        })
        .control_size(ControlSize::Small)
        .disabled(panel.accept_disabled())
        .on_press_tx(move |s: &mut S, tx| accept_cmd(s, ReviewCommand::Accept(id), tx));
    if exporting {
        accept_btn = accept_btn.leading(Loader::new().size(12.0).color(theme.accent).build(kit));
    }

    let footer = row()
        .key("agent-review-footer")
        .w_full()
        .flex_wrap()
        .items_center()
        .gap(8.0)
        .px(16.0)
        .py(10.0)
        .fill(theme.paper)
        .border_sides([1.0, 0.0, 0.0, 0.0], theme.rule)
        .child(
            Button::new(tr("review.previous"))
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .disabled(!panel.review.has_previous())
                .on_press_tx(move |s: &mut S, tx| prev_cmd(s, ReviewCommand::PreviousPage, tx))
                .build(kit)
                .key("agent-previous"),
        )
        .child(
            text(i18n_text(
                "review.page",
                &[("page".to_owned(), page_num.to_string())],
                &format!("Page {page_num}"),
            ))
            .key("agent-page-indicator")
            .font(theme.detail)
            .color(theme.muted),
        )
        .child(
            Button::new(tr("review.next"))
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .disabled(!panel.review.has_next())
                .on_press_tx(move |s: &mut S, tx| next_cmd(s, ReviewCommand::NextPage, tx))
                .build(kit)
                .key("agent-next"),
        )
        .child(spacer())
        .child(
            Button::new(tr("review.reject"))
                .variant(ButtonVariant::Danger)
                .control_size(ControlSize::Small)
                .on_press_tx(move |s: &mut S, tx| reject_cmd(s, ReviewCommand::Reject(id), tx))
                .build(kit)
                .key("agent-reject"),
        )
        .child(accept_btn.build(kit).key("agent-accept"));

    col()
        .key("agent-review-detail")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .h_full()
        .child(manifest_box)
        .child(diff_area)
        .child(footer)
}

#[allow(clippy::too_many_arguments)]
fn render_hunk_header<S: 'static>(
    file_idx: usize,
    collapsed: bool,
    hunk: Option<&PreviewHunk>,
    file: Option<&FileDiff>,
    navigable: bool,
    theme: WorkbenchTheme,
    kit: &Kit,
    on_toggle: impl Fn(&mut S) + 'static,
    on_reveal: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    let path = hunk
        .map(|h| h.path.as_str())
        .or_else(|| file.map(FileDiff::path))
        .unwrap_or("");
    let (op_label, op_variant, subtitle) = match hunk {
        Some(h) => {
            let (before_start, after_start) = (h.before_offset.get(), h.after_offset.get());
            let (op_key, variant) = if h.before_complete && before_start == 0 && h.before.is_empty()
            {
                ("workbench.insert", BadgeVariant::Success)
            } else if h.after_complete && after_start == 0 && h.after.is_empty() {
                ("workbench.delete", BadgeVariant::Danger)
            } else {
                ("workbench.replace", BadgeVariant::Accent)
            };
            let change_text = i18n_text(
                if before_start > 0 || after_start > 0 {
                    "review.continuation"
                } else {
                    "review.change_offset"
                },
                &[
                    ("edit".to_owned(), (h.edit_index + 1).to_string()),
                    ("offset".to_owned(), h.start.get().to_string()),
                ],
                "Change",
            );
            let orig = chunk_label(
                "review.original_chunk",
                before_start,
                h.before.len(),
                h.before_complete,
            );
            let repl = chunk_label(
                "review.replacement_chunk",
                after_start,
                h.after.len(),
                h.after_complete,
            );
            (
                tr(op_key),
                variant,
                format!("{change_text} · {orig} · {repl}"),
            )
        }
        None => (tr("workbench.replace"), BadgeVariant::Subtle, String::new()),
    };

    let (adds, dels) = (
        file.map_or(0, FileDiff::additions),
        file.map_or(0, FileDiff::deletions),
    );
    let mut top = row()
        .w_full()
        .items_center()
        .gap(6.0)
        .child(
            el().key(format!("agent-hunk-toggle-{file_idx}"))
                .role("button")
                .size(20.0, 20.0)
                .center()
                .radius(4.0)
                .cursor(Cursor::Pointer)
                .hover_fill(theme.hover)
                .on_press(on_toggle)
                .child(
                    text(if collapsed { "▸" } else { "▾" })
                        .font(theme.detail)
                        .color(theme.muted),
                ),
        )
        .child(
            text(path.to_owned())
                .font(TextStyle::new(13.0, 600.0).lh(18.0))
                .color(theme.ink)
                .truncate()
                .shrink(),
        )
        .child(Badge::new(op_label).variant(op_variant).build(kit));

    if adds > 0 {
        top = top.child(
            text(format!("+{adds}"))
                .font(theme.detail.mono())
                .color(theme.saved),
        );
    }
    if dels > 0 {
        top = top.child(
            text(format!("−{dels}"))
                .font(theme.detail.mono())
                .color(theme.error),
        );
    }
    top = top.child(spacer());
    if navigable {
        top = top.child(
            Button::new(tr("review.show_in_document"))
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press_tx(on_reveal)
                .build(kit)
                .key(format!("agent-hunk-reveal-{file_idx}")),
        );
    }

    col()
        .w_full()
        .h_full()
        .px(12.0)
        .py(6.0)
        .gap(2.0)
        .fill(theme.raised)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule)
        .child(top)
        .child(
            text(subtitle)
                .font(theme.detail)
                .color(theme.muted)
                .truncate(),
        )
}

fn chunk_label(key: &'static str, start: usize, len: usize, complete: bool) -> String {
    let state = tr(if complete {
        "review.complete"
    } else {
        "review.continues"
    });
    i18n_text(
        key,
        &[
            ("start".to_owned(), start.to_string()),
            ("end".to_owned(), (start + len).to_string()),
            ("state".to_owned(), state),
        ],
        "",
    )
}

fn render_decisions(decisions: &[ReviewDecision], theme: WorkbenchTheme, kit: &Kit) -> El {
    let mut section = col()
        .key("agent-review-decisions")
        .w_full()
        .pt(8.0)
        .gap(6.0)
        .child(
            text(tr("review.recent_decisions"))
                .font(theme.detail)
                .color(theme.muted),
        );

    for decision in decisions {
        let (status_key, status_var) = if decision.save_failed {
            ("review.decision_save_failed", BadgeVariant::Warning)
        } else {
            match decision.state {
                ProposalState::Accepted => ("review.decision_accepted", BadgeVariant::Success),
                ProposalState::PartiallyApplied => {
                    ("review.decision_partial", BadgeVariant::Warning)
                }
                ProposalState::Rejected => ("review.decision_rejected", BadgeVariant::Neutral),
                ProposalState::Pending => ("review.decision_pending", BadgeVariant::Subtle),
            }
        };
        let actor = match &decision.actor {
            DecisionActor::Human => tr("review.decision_human"),
            DecisionActor::Reviewer { client, principal } => {
                let id_short: String = principal.chars().take(8).collect();
                i18n_text(
                    "review.decision_reviewer",
                    &[
                        ("client".to_owned(), client.clone()),
                        ("id".to_owned(), id_short.clone()),
                    ],
                    &format!("Reviewer {client} · {id_short}"),
                )
            }
        };
        let author = i18n_text(
            "review.decision_author",
            &[("author".to_owned(), decision.author.clone())],
            &format!("Author {}", decision.author),
        );
        let mut card = col()
            .key(format!("agent-review-decision-{}", decision.id.get()))
            .w_full()
            .px(10.0)
            .py(8.0)
            .gap(3.0)
            .radius(8.0)
            .fill(theme.paper)
            .border(1.0, theme.rule)
            .child(
                row()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(6.0)
                    .child(Badge::new(tr(status_key)).variant(status_var).build(kit))
                    .child(
                        text(format!("#{}", decision.id.get()))
                            .font(theme.detail.mono())
                            .color(theme.muted),
                    ),
            );
        if let Some(path) = &decision.path {
            card = card.child(
                text(path.clone())
                    .font(theme.detail)
                    .color(theme.ink)
                    .truncate(),
            );
        }
        card = card
            .child(
                text(author)
                    .font(theme.detail)
                    .color(theme.muted)
                    .truncate(),
            )
            .child(text(actor).font(theme.detail).color(theme.muted).truncate());
        if let Some(reason) = &decision.reason {
            card = card.child(
                text(reason.clone())
                    .font(theme.detail)
                    .color(theme.muted)
                    .wrap_anywhere(),
            );
        }
        section = section.child(card);
    }
    section
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::Duration;

    use pica_buffer::{TextEdit as BufferEdit, Timestamp, Transaction};
    use pica_export::{
        BundledEnvironment, ExportEnvironment, ExportError, ExportRequest, ReadyRuntime,
        RuntimeStatus,
    };
    use pica_mcp::{McpServer, ServerConfig, WriteMode};
    use pica_workspace::{WorkspaceConfig, WorkspaceSession};
    use rune::{Cx, Env, Runtime};
    use rune_kit::diff::LineKind;
    use serde_json::{Value, json};

    use super::*;

    fn rpc(server: &mut McpServer, session: u64, request: Value) -> Value {
        let line = serde_json::to_string(&request).expect("encode request");
        let reply = server
            .handle_live_message(session, &line)
            .expect("json-rpc reply");
        serde_json::from_str(&reply).expect("decode reply")
    }

    fn init_agent(server: &mut McpServer, session: u64, client: &str) {
        let resp = rpc(
            server,
            session,
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": { "protocolVersion": "2024-11-05", "clientInfo": { "name": client } }
            }),
        );
        assert!(resp.get("error").is_none(), "init failed: {resp}");
    }

    fn doc_read_revision(server: &mut McpServer, session: u64, path: &str) -> u64 {
        let resp = rpc(
            server,
            session,
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": { "name": "doc_read", "arguments": { "path": path } }
            }),
        );
        let payload = resp
            .pointer("/result/structuredContent")
            .cloned()
            .unwrap_or_else(|| {
                let raw = resp
                    .pointer("/result/content/0/text")
                    .and_then(Value::as_str)
                    .expect("doc_read text");
                serde_json::from_str(raw).expect("doc_read json")
            });
        payload["revision"].as_u64().expect("revision token")
    }

    fn propose_edit(
        server: &mut McpServer,
        session: u64,
        path: &str,
        revision: u64,
        start: usize,
        end: usize,
        replacement: &str,
    ) -> ProposalId {
        let resp = rpc(
            server,
            session,
            json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "doc_apply_edits",
                    "arguments": {
                        "path": path,
                        "expected_revision": revision,
                        "edits": [{ "range": { "start": start, "end": end }, "replacement": replacement }]
                    }
                }
            }),
        );
        let payload = resp
            .pointer("/result/structuredContent")
            .cloned()
            .unwrap_or_else(|| {
                let raw = resp
                    .pointer("/result/content/0/text")
                    .and_then(Value::as_str)
                    .expect("proposal text");
                serde_json::from_str(raw).expect("proposal json")
            });
        ProposalId::new(payload["proposal_id"].as_u64().expect("proposal_id"))
    }

    fn setup_server(files: &[(&str, &str)]) -> (tempfile::TempDir, McpServer) {
        let dir = tempfile::tempdir().expect("tempdir");
        for (rel, body) in files {
            let full = dir.path().join(rel);
            if let Some(parent) = full.parent() {
                fs::create_dir_all(parent).expect("mkdir");
            }
            fs::write(full, body).expect("write");
        }
        let ws = WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).expect("workspace");
        let mut server = McpServer::new(
            ws,
            ServerConfig {
                mode: WriteMode::ReviewRequired,
                ..ServerConfig::default()
            },
        );
        server.enable_live();
        (dir, server)
    }

    #[test]
    fn sequential_review_gates_acceptance_until_terminal_page_and_preserves_back_navigation() {
        let (_dir, mut server) = setup_server(&[("note.md", "# Title\n\nold\n")]);
        init_agent(&mut server, 1, "claude-code");
        let rev = doc_read_revision(&mut server, 1, "note.md");
        let large_replacement = "中文内容🙂段落\n".repeat(600);
        let id = propose_edit(&mut server, 1, "note.md", rev, 9, 12, &large_replacement);

        let mut state = ReviewState::new();
        state.set_visible(true, &mut server);
        assert_eq!(state.pending_count(), 1);
        assert_eq!(state.selected(), Some(id));
        assert!(state.review_session().has_next());
        assert!(!state.review_session().has_previous());
        assert!(state.accept_disabled());
        assert_eq!(state.accept_block_reason(), Some(tr("review.incomplete")));

        let err = state
            .accept(id, &mut server)
            .expect_err("incomplete review must be blocked");
        assert_eq!(err, ReviewError::ReviewIncomplete(id));
        assert_eq!(state.pending_count(), 1);

        let mut pages = 1usize;
        while state.review_session().has_next() {
            state.next_page(&mut server).expect("next page");
            pages += 1;
            assert!(pages <= ReviewSession::CURSOR_HISTORY_LIMIT);
        }
        assert!(pages >= 2);
        assert!(!state.accept_disabled());
        assert!(state.accept_block_reason().is_none());

        state.previous_page(&mut server).expect("previous page");
        assert!(!state.accept_disabled());

        let outcome = state
            .accept(id, &mut server)
            .expect("accept complete review");
        assert!(matches!(outcome, ProposalOutcome::Edited { .. }));
        assert_eq!(state.pending_count(), 0);
        assert_eq!(state.recent_decisions().len(), 1);
        assert_eq!(state.recent_decisions()[0].actor, DecisionActor::Human);
        assert_eq!(state.recent_decisions()[0].state, ProposalState::Accepted);
    }

    #[test]
    fn stale_proposal_and_plan_hash_mismatch_are_rejected_while_reject_stays_available() {
        let (_dir, mut server) = setup_server(&[("doc.md", "hello 中文🙂\n")]);
        init_agent(&mut server, 1, "codex");
        let rev = doc_read_revision(&mut server, 1, "doc.md");
        let id = propose_edit(&mut server, 1, "doc.md", rev, 6, 16, "世界👋");

        let mut state = ReviewState::new();
        state.set_visible(true, &mut server);
        assert!(!state.accept_disabled());

        let bad_hash = "0000000000000000000000000000000000000000000000000000000000000000";
        assert_eq!(
            state.accept_with_hash(id, bad_hash, &mut server),
            Err(ReviewError::Mcp(McpError::PlanHashMismatch(id)))
        );

        let path = server.workspace().resolve("doc.md").expect("resolve");
        let doc_id = server.workspace().find_open(&path).expect("open doc");
        server
            .workspace_mut()
            .document_mut(doc_id)
            .expect("doc")
            .commit(
                None,
                &Transaction::new(vec![BufferEdit::insert(BufferOffset::ZERO, "!")]),
                None,
                Timestamp::from_millis(1),
            )
            .expect("human edit");
        state.notify_changed(&mut server);

        assert!(state.accept_disabled());
        assert_eq!(state.accept_block_reason(), Some(tr("review.stale_reason")));
        assert_eq!(state.accept(id, &mut server), Err(ReviewError::Stale(id)));
        assert!(state.reveal_hunk(0, &mut server).is_none());
        assert_eq!(state.error(), Some(tr("review.navigation_stale").as_str()));

        state
            .reject(id, &mut server)
            .expect("reject stale proposal");
        assert_eq!(state.pending_count(), 0);
        assert_eq!(state.recent_decisions()[0].state, ProposalState::Rejected);
    }

    #[test]
    fn diff_state_hunk_construction_builds_myers_word_highlights_and_supports_mode_switch() {
        let (_dir, mut server) = setup_server(&[("guide.md", "# 标题\n\nhello old world\n")]);
        init_agent(&mut server, 1, "agent");
        let rev = doc_read_revision(&mut server, 1, "guide.md");
        let _id = propose_edit(&mut server, 1, "guide.md", rev, 10, 25, "hello new world");

        let mut state = ReviewState::new();
        state.set_visible(true, &mut server);

        let files = state.diff_state().files();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path(), "guide.md");
        assert_eq!(files[0].additions(), 1);
        assert_eq!(files[0].deletions(), 1);
        let changed: Vec<_> = files[0]
            .hunks
            .iter()
            .flat_map(|h| &h.lines)
            .filter(|l| matches!(l.kind, LineKind::Added | LineKind::Removed))
            .collect();
        assert_eq!(changed.len(), 2);
        assert!(changed.iter().all(|l| !l.changes.is_empty()));

        assert_eq!(state.diff_state().mode(), DiffMode::Unified);
        state.handle_command(ReviewCommand::SetDiffMode(DiffMode::Split), &mut server);
        assert_eq!(state.diff_state().mode(), DiffMode::Split);
        state.handle_command(ReviewCommand::ToggleDiffWrap, &mut server);
        assert!(state.diff_state().wrap());
    }

    #[test]
    fn ready_hunk_reveal_emits_exact_utf8_range_for_cjk_and_emoji() {
        let (_dir, mut server) = setup_server(&[("cjk.md", "前缀 中文🙂 后缀\n")]);
        init_agent(&mut server, 1, "claude-code");
        let rev = doc_read_revision(&mut server, 1, "cjk.md");
        let start = "前缀 ".len();
        let end = start + "中文🙂".len();
        let _id = propose_edit(&mut server, 1, "cjk.md", rev, start, end, "世界👋");

        let mut state = ReviewState::new();
        state.set_visible(true, &mut server);
        assert_eq!(
            state.reveal_hunk(0, &mut server),
            Some(ReviewAction::RevealHunk {
                client: "claude-code".to_owned(),
                path: "cjk.md".to_owned(),
                range: BufferOffset::new(start)..BufferOffset::new(end),
            })
        );
    }

    #[test]
    fn rename_summary_and_notices_report_applied_and_skipped_references() {
        let (_dir, mut server) =
            setup_server(&[("old.md", "# Old\n"), ("ref.md", "See [link](old.md).\n")]);
        init_agent(&mut server, 1, "claude-code");
        let resp = rpc(
            &mut server,
            1,
            json!({
                "jsonrpc": "2.0",
                "id": 10,
                "method": "tools/call",
                "params": {
                    "name": "doc_rename",
                    "arguments": { "from_path": "old.md", "to_path": "new.md", "update_links": true }
                }
            }),
        );
        assert!(
            resp.get("error").is_none(),
            "rename proposal failed: {resp}"
        );

        let mut state = ReviewState::new();
        state.set_visible(true, &mut server);
        let id = state.selected().expect("rename proposal");
        let actions = state.handle_command(ReviewCommand::Accept(id), &mut server);
        assert!(
            actions
                .iter()
                .any(|a| matches!(a, ReviewAction::Resolved { id: rid, .. } if *rid == id))
        );

        let summary = state.rename_summary().expect("rename summary");
        assert_eq!(
            (
                summary.from.as_str(),
                summary.to.as_str(),
                summary.total,
                summary.applied
            ),
            ("old.md", "new.md", 1, 1)
        );
        assert!(summary.failed.is_empty() && !summary.has_remaining);

        let manifest_with_skipped = ProposalManifest {
            id: ProposalId::new(99),
            client: "agent".to_owned(),
            kind: "rename",
            paths: vec!["old.md".to_owned(), "new.md".to_owned()],
            skipped: vec!["broken.md".to_owned()],
            file_count: 1,
            edit_count: 0,
            plan_hash: "abc".to_owned(),
            status: PreviewStatus::FileOperation,
        };
        assert!(
            skipped_rename_notice(&manifest_with_skipped)
                .expect("skipped")
                .contains("broken.md")
        );
    }

    #[test]
    fn export_approval_runs_in_background_with_per_proposal_guard_and_panel_gate() {
        struct GateEnv {
            empty_root: std::path::PathBuf,
            started: mpsc::Sender<()>,
            release: Mutex<mpsc::Receiver<()>>,
        }
        impl ExportEnvironment for GateEnv {
            fn status(&self) -> RuntimeStatus {
                let _ = self.started.send(());
                if let Ok(rx) = self.release.lock() {
                    let _ = rx.recv_timeout(Duration::from_secs(5));
                }
                BundledEnvironment::at(&self.empty_root).status()
            }
            fn recheck(&self) -> RuntimeStatus {
                self.status()
            }
            fn run(&self, _rt: &ReadyRuntime, _req: &ExportRequest<'_>) -> Result<(), ExportError> {
                Err(ExportError::RuntimeUnavailable {
                    detail: "test".to_owned(),
                })
            }
        }

        let (_dir, mut server) = setup_server(&[("doc.md", "# Hi\n"), ("out.html", "<p>old</p>")]);
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let empty_dir = tempfile::tempdir().expect("empty runtime dir");
        server.set_export_environment(Arc::new(GateEnv {
            empty_root: empty_dir.path().to_path_buf(),
            started: started_tx,
            release: Mutex::new(release_rx),
        }));

        init_agent(&mut server, 1, "exporter");
        let resp = rpc(
            &mut server,
            1,
            json!({
                "jsonrpc": "2.0",
                "id": 20,
                "method": "tools/call",
                "params": {
                    "name": "doc_export",
                    "arguments": { "path": "doc.md", "format": "html", "output_path": "out.html", "overwrite": true }
                }
            }),
        );
        assert!(resp.get("error").is_none(), "doc_export failed: {resp}");

        let mut state = ReviewState::new();
        let wakes = Arc::new(AtomicUsize::new(0));
        state.install_waker({
            let wakes = Arc::clone(&wakes);
            Arc::new(move || {
                wakes.fetch_add(1, Ordering::SeqCst);
            })
        });
        state.notify_changed(&mut server);
        assert_eq!(state.pending_count(), 1);
        assert_eq!(state.refreshes(), 0);

        state.set_visible(true, &mut server);
        assert_eq!(state.refreshes(), 1);
        let id = state.selected().expect("export proposal");

        assert!(state.start_accept(id, &mut server).is_empty());
        assert!(state.is_exporting(id) && state.accept_disabled());
        assert!(state.start_accept(id, &mut server).is_empty());

        started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("worker started");
        release_tx.send(()).expect("release worker");

        let mut drained = Vec::new();
        for _ in 0..400 {
            drained.extend(state.poll(&mut server));
            if !state.is_exporting(id) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!state.is_exporting(id));
        assert!(wakes.load(Ordering::SeqCst) >= 1);
        assert!(drained.iter().any(|a| matches!(a, ReviewAction::Notice(_))));
        assert_eq!(state.pending_count(), 1);

        state.set_enabled(false);
        assert_eq!(state.pending_count(), 0);
    }

    #[test]
    fn headless_rune_review_view_renders_diff_view_and_dispatches_commands() {
        struct Host {
            server: McpServer,
            review: ReviewState,
            actions: Vec<ReviewAction>,
        }

        let (_dir, mut server) = setup_server(&[("doc.md", "# Title\n\nold line\n")]);
        init_agent(&mut server, 1, "claude-code");
        let rev = doc_read_revision(&mut server, 1, "doc.md");
        let _id = propose_edit(&mut server, 1, "doc.md", rev, 9, 17, "new line");

        let mut review = ReviewState::new();
        review.set_visible(true, &mut server);
        let host = Host {
            server,
            review,
            actions: Vec::new(),
        };

        fn host_view(s: &Host, _cx: &mut Cx<Host>) -> El {
            view(
                s,
                WorkbenchTheme::new(false),
                |s: &Host| &s.review,
                |s: &mut Host| &mut s.review,
                |s: &mut Host, cmd, _tx| {
                    let emitted = s.review.handle_command(cmd, &mut s.server);
                    s.actions.extend(emitted);
                },
            )
        }

        let mut rt = Runtime::new(host, host_view, (1100.0, 720.0), Env::new(false, 1.0));
        rt.frame(0.0);

        let paths: Vec<String> = rt.elements().into_iter().map(|e| e.path).collect();
        assert!(paths.iter().any(|p| p.contains(REVIEW_PAGE_KEY)));
        assert!(paths.iter().any(|p| p.contains(REVIEW_DIFF_KEY)));
        assert!(paths.iter().any(|p| p.contains("review-technical")));
        assert!(paths.iter().any(|p| p.contains("agent-hunk-reveal-0")));

        rt.try_click("review-technical")
            .expect("toggle technical details");
        rt.frame(0.016);
        assert!(rt.state.review.technical_details());

        let reveal_path = rt
            .elements()
            .into_iter()
            .find(|e| e.path.ends_with("agent-hunk-reveal-0"))
            .map(|e| e.path)
            .expect("reveal button path");
        rt.try_click(&reveal_path).expect("click reveal hunk");
        rt.frame(0.016);
        assert!(matches!(
            rt.state.actions.first(),
            Some(ReviewAction::RevealHunk { client, path, .. }) if client == "claude-code" && path == "doc.md"
        ));
    }
}
