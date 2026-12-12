//! Agent Review Center (`agent_review` plugin) for `pica-ui`.
//!
//! Wraps [`pica_workbench::ReviewSession`], [`pica_workbench::PanelGate`], and
//! [`crate::diff_ui::VirtualDiffState`] to present pending Live-Attached MCP proposals
//! with a virtualized Unified/Split diff view (`similar` + `El::virtual_rows`, word/CJK-level
//! highlights). Document text always remains in `pica-buffer::Rope` /
//! `DocumentSession`; only the current bounded [`ProposalPreviewPage`] is held.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, Sender};

use pica_buffer::BufferOffset;
use pica_export::CancelToken;
use pica_mcp::{
    AgentTouch, DecisionActor, ExportApprovalResult, McpError, McpServer, PreviewHunk,
    PreviewStatus, ProposalAction, ProposalId, ProposalManifest, ProposalOutcome,
    ProposalPreviewPage, ProposalState, ReviewDecision,
};
use pica_workbench::review_engine::{
    AgentAttribution, CollisionAlertSummary, EffectiveVerdict, ReviewSortKey, ReviewVerdict,
    RiskAssessment, RiskLevel, RiskReason, VerdictPin, VerdictStore, ViewportReadProgress,
    ViewportReadStore, classify_path, classify_paths, content_fingerprint,
    normalize_workspace_path, sort_review_queue_by,
};
use pica_workbench::{PanelGate, ReviewError, ReviewSession};
use rune::{El, ScrollSpec, Tx, Waker, col, el, icon, row, spacer, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Kit, Loader, ScrollBar as _, glyphs,
};

use crate::agent_inline_review::collision_alert_for_doc;
use crate::diff_ui::{
    DiffLayoutMode, VirtualDiffFile, VirtualDiffState, diff_mode_toggle, diff_stat_badges,
    virtual_diff_view_tracked,
};
use crate::i18n::{SIMPLIFIED_CHINESE, current_locale, tr, tr_fmt};
use crate::theme::WorkbenchTheme;
use crate::ui_kit::{button_base, icon_button, sunken_card};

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
    /// Opens a workspace-relative document path in the editor (e.g. from a queued re-review).
    OpenDocument(String),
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
    /// Switch the virtual diff viewer between Unified and Split layouts.
    SetDiffMode(DiffLayoutMode),
    /// Toggle soft line wrapping in the Myers diff viewer.
    ToggleDiffWrap,
    /// Expand or collapse technical metadata (proposal ID, plan hash, revisions).
    ToggleTechnicalDetails,
    /// Dismiss the last rename-update reference summary banner.
    DismissRenameSummary,
    /// Record a revision-pinned review verdict (`Approved` / `Dismissed`) on the selected proposal.
    MarkVerdict(ReviewVerdict),
    /// Record a revision-pinned review verdict on a queued standalone re-review item.
    MarkRereviewVerdict {
        path: String,
        verdict: ReviewVerdict,
    },
    /// Open a queued standalone re-review document in the editor.
    OpenRereview(String),
    /// Remove a queued standalone re-review item from the review queue.
    RemoveRereview(String),
}

/// Cached live content/revision/collision snapshot for a workspace document in the review queue.
#[derive(Clone, Debug)]
struct DocReviewSnapshot {
    fingerprint: String,
    revision: Option<u64>,
    collision: Option<CollisionAlertSummary>,
}

/// Standalone document or published artifact queued for explicit human re-review.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct QueuedRereviewItem {
    /// Normalized workspace-relative path.
    pub path: String,
    /// Display title (artifact title or filename).
    pub title: String,
    /// Optional `#425` artifact identifier.
    pub artifact_id: Option<String>,
    /// Optional `#425` artifact version number.
    pub version: Option<u32>,
    /// Content SHA-256 fingerprint captured when queued or refreshed.
    pub content_fingerprint: String,
    /// Optional live document revision captured when queued or refreshed.
    pub revision: Option<u64>,
    /// Path risk classification (`High` / `Medium` / `Normal`).
    pub risk: RiskAssessment,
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
    Some(tr_fmt!(
        "review.rename_partial",
        failed => failed.len(),
        total => updates.len(),
        paths => failed.join(", ")
    ))
}

/// Warning shown when a rename plan could not scan some Markdown files.
#[must_use]
pub(crate) fn skipped_rename_notice(manifest: &ProposalManifest) -> Option<String> {
    if manifest.skipped.is_empty() {
        return None;
    }
    let paths = manifest.skipped.join(", ");
    Some(tr_fmt!("review.rename_skipped", paths => paths))
}

/// Converts each [`PreviewHunk`] in `page` into a [`VirtualDiffFile`] with word/CJK-level
/// change spans (pure `Send`, zero `rune_kit::diff::FileDiff::between`).
#[must_use]
pub(crate) fn file_diffs_for_page(page: &ProposalPreviewPage) -> Vec<VirtualDiffFile> {
    page.hunks
        .iter()
        .map(|hunk| VirtualDiffFile::from_texts(hunk.path.clone(), &hunk.before, &hunk.after, 3))
        .collect()
}

struct CompletedExportApproval {
    id: ProposalId,
    cancel: CancelToken,
    result: ExportApprovalResult,
}

/// Main-pane Agent Review Center state wrapping [`ReviewSession`], [`PanelGate`],
/// [`VirtualDiffState`], [`VerdictStore`], and [`ViewportReadStore`].
pub(crate) struct ReviewState {
    enabled: bool,
    gate: PanelGate,
    review: ReviewSession,
    diff: VirtualDiffState,
    manifests: Vec<ProposalManifest>,
    doc_snapshots: HashMap<String, DocReviewSnapshot>,
    recent_touches: Vec<AgentTouch>,
    verdicts: VerdictStore,
    viewport_reads: ViewportReadStore,
    active_viewport_meta: Option<(String, String, Option<u64>, usize)>,
    rereview_queue: Vec<QueuedRereviewItem>,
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
        let mut diff = VirtualDiffState::default();
        diff.set_show_file_headers(true);
        Self {
            enabled: true,
            gate: PanelGate::with_visible(false),
            review: ReviewSession::default(),
            diff,
            manifests: Vec::new(),
            doc_snapshots: HashMap::new(),
            recent_touches: Vec::new(),
            verdicts: VerdictStore::new(),
            viewport_reads: ViewportReadStore::new(),
            active_viewport_meta: None,
            rereview_queue: Vec::new(),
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
        self.doc_snapshots.clear();
        self.recent_touches.clear();
        self.active_viewport_meta = None;
        self.rereview_queue.clear();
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

    /// How many times the proposal list was reloaded via [`PanelGate`].
    #[cfg(test)]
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

    /// Pending proposal & queued re-review count for the status-bar badge (`0` when plugin is disabled).
    #[must_use]
    pub(crate) fn pending_count(&self) -> usize {
        if self.enabled {
            let pending_rereviews = self
                .rereview_queue
                .iter()
                .filter(|item| self.effective_verdict_for_rereview(item).is_pending())
                .count();
            self.pending_badge.saturating_add(pending_rereviews)
        } else {
            0
        }
    }

    /// Ordered pending proposal manifests (risk-first sorted).
    #[cfg(test)]
    #[must_use]
    pub(crate) fn manifests(&self) -> &[ProposalManifest] {
        &self.manifests
    }

    /// Queued standalone re-review items (e.g. from the `#425` Artifact panel).
    #[cfg(test)]
    #[must_use]
    pub(crate) fn rereview_queue(&self) -> &[QueuedRereviewItem] {
        &self.rereview_queue
    }

    /// Queues a document or `#425` artifact path for explicit desktop re-review in risk-first order.
    pub(crate) fn queue_rereview_item(
        &mut self,
        path: impl AsRef<str>,
        title: impl Into<String>,
        artifact_id: Option<String>,
        version: Option<u32>,
        content: &str,
        revision: Option<u64>,
    ) {
        let normalized = normalize_workspace_path(path.as_ref());
        let fp = content_fingerprint(content);
        let risk = classify_path(&normalized);
        let title = title.into();
        if let Some(existing) = self
            .rereview_queue
            .iter_mut()
            .find(|item| item.path == normalized)
        {
            existing.title = title;
            existing.artifact_id = artifact_id;
            existing.version = version;
            existing.content_fingerprint = fp.clone();
            existing.revision = revision;
            existing.risk = risk;
        } else {
            self.rereview_queue.push(QueuedRereviewItem {
                path: normalized.clone(),
                title,
                artifact_id,
                version,
                content_fingerprint: fp.clone(),
                revision,
                risk,
            });
        }
        self.doc_snapshots
            .entry(normalized)
            .and_modify(|snap| {
                snap.fingerprint = fp.clone();
                snap.revision = revision;
            })
            .or_insert_with(|| DocReviewSnapshot {
                fingerprint: fp,
                revision,
                collision: None,
            });
        self.sort_rereview_queue();
    }

    /// Whether `path` currently has a recorded verdict or queued re-review entry.
    #[must_use]
    pub(crate) fn tracks_document(&self, path: &str) -> bool {
        let norm = normalize_workspace_path(path);
        self.verdicts.get(&norm).is_some()
            || self.rereview_queue.iter().any(|item| item.path == norm)
    }

    /// Refreshes cached content fingerprint and revision for `path` (automatically
    /// invalidating any revision-pinned verdict whose content or revision diverged).
    pub(crate) fn refresh_document_content(
        &mut self,
        path: &str,
        content: &str,
        revision: Option<u64>,
    ) {
        let normalized = normalize_workspace_path(path);
        let fp = content_fingerprint(content);
        if let Some(item) = self
            .rereview_queue
            .iter_mut()
            .find(|item| item.path == normalized)
        {
            item.content_fingerprint = fp.clone();
            item.revision = revision;
        }
        self.doc_snapshots
            .entry(normalized)
            .and_modify(|snap| {
                snap.fingerprint = fp.clone();
                snap.revision = revision;
            })
            .or_insert_with(|| DocReviewSnapshot {
                fingerprint: fp,
                revision,
                collision: None,
            });
        self.sort_rereview_queue();
    }

    /// Records a revision-pinned [`ReviewVerdict`] for `doc_path` at exact `(content, revision)`.
    #[cfg(test)]
    pub(crate) fn record_doc_verdict(
        &mut self,
        doc_path: &str,
        content: &str,
        revision: Option<u64>,
        hunk_fingerprint: Option<String>,
        verdict: ReviewVerdict,
    ) {
        let pin = VerdictPin::for_content(doc_path, content, revision, hunk_fingerprint);
        self.verdicts.record_verdict(pin, verdict);
        self.refresh_document_content(doc_path, content, revision);
    }

    /// Evaluates the effective revision-pinned verdict for `doc_path` against `(content, revision)`.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn effective_doc_verdict(
        &self,
        doc_path: &str,
        content: &str,
        revision: Option<u64>,
    ) -> EffectiveVerdict {
        let fp = content_fingerprint(content);
        self.verdicts.effective_verdict(doc_path, &fp, revision)
    }

    /// Evaluates the effective revision-pinned verdict for a queued re-review item.
    #[must_use]
    pub(crate) fn effective_verdict_for_rereview(
        &self,
        item: &QueuedRereviewItem,
    ) -> EffectiveVerdict {
        self.verdicts
            .effective_verdict(&item.path, &item.content_fingerprint, item.revision)
    }

    /// Evaluates the effective revision-pinned verdict for a proposal manifest.
    #[must_use]
    pub(crate) fn effective_verdict_for_manifest(
        &self,
        manifest: &ProposalManifest,
    ) -> EffectiveVerdict {
        effective_verdict_for_manifest_in(&self.verdicts, manifest, &self.doc_snapshots)
    }

    /// Evaluates the effective revision-pinned verdict for the currently selected proposal.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn selected_verdict(&self) -> Option<EffectiveVerdict> {
        let id = self.selected?;
        let manifest = self.manifests.iter().find(|m| m.id == id)?;
        Some(self.effective_verdict_for_manifest(manifest))
    }

    /// Active multi-agent collision alert for the currently selected proposal, if any.
    #[must_use]
    pub(crate) fn selected_collision(&self) -> Option<&CollisionAlertSummary> {
        let id = self.selected?;
        let manifest = self.manifests.iter().find(|m| m.id == id)?;
        manifest.paths.iter().find_map(|path| {
            let norm = normalize_workspace_path(path);
            self.doc_snapshots.get(&norm)?.collision.as_ref()
        })
    }

    /// Scroll-proven viewport-read coverage progress for the currently displayed diff.
    #[must_use]
    pub(crate) fn viewport_read_progress(&self) -> ViewportReadProgress {
        if let Some((doc_key, _, _, _)) = self.active_viewport_meta.as_ref()
            && let Some(tracker) = self.viewport_reads.get(doc_key)
        {
            return tracker.progress();
        }
        ViewportReadProgress {
            read_units: 0,
            total_units: self.diff.total_change_blocks(),
            ratio: if self.diff.total_change_blocks() == 0 {
                1.0
            } else {
                0.0
            },
            fully_read: self.diff.total_change_blocks() == 0,
            unread_indices: (0..self.diff.total_change_blocks()).collect(),
        }
    }

    /// Records visible flat virtual diff rows from `El::virtual_rows::on_visible_rows`.
    /// Returns `true` when at least one previously unread change block became visible.
    pub(crate) fn on_visible_diff_rows(&mut self, flat_range: Range<usize>) -> bool {
        let Some((doc_key, fp, rev, total_blocks)) = self.active_viewport_meta.clone() else {
            return false;
        };
        let blocks = self.diff.change_blocks_in_flat_range(flat_range);
        if blocks.is_empty() {
            return false;
        }
        let tracker = self
            .viewport_reads
            .tracker_for(&doc_key, &fp, rev, total_blocks);
        let mut newly_read = false;
        for block_idx in blocks {
            if tracker.mark_block_read(block_idx) {
                newly_read = true;
            }
        }
        newly_read
    }

    fn sort_rereview_queue(&mut self) {
        let verdicts = &self.verdicts;
        sort_review_queue_by(&mut self.rereview_queue, |item| {
            let is_pending = verdicts
                .effective_verdict(&item.path, &item.content_fingerprint, item.revision)
                .is_pending();
            ReviewSortKey {
                risk: item.risk.level,
                is_pending,
                doc_path: item.path.as_str(),
                updated_at_ms: u64::from(item.version.unwrap_or(0)),
                key: item.path.as_str(),
            }
        });
    }

    /// Recent review decision receipts, newest first.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn recent_decisions(&self) -> &[ReviewDecision] {
        &self.recent_decisions
    }

    /// Currently selected proposal identifier.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn selected(&self) -> Option<ProposalId> {
        self.selected
    }

    /// Bounded sequential review state for the selected proposal.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn review_session(&self) -> &ReviewSession {
        &self.review
    }

    /// Virtual diff state backing the Unified/Split diff view.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn diff_state(&self) -> &VirtualDiffState {
        &self.diff
    }

    /// Whether technical details (proposal ID, plan hash, revisions) are expanded.
    #[cfg(test)]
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

    /// Reloads pending manifests and recent decisions in risk-first order while preserving
    /// same-plan pagination progress. Switching proposals or observing a new plan hash resets cursors.
    pub(crate) fn refresh(&mut self, server: &mut McpServer) {
        if !self.enabled {
            return;
        }
        self.gate.ran();
        self.recent_decisions = server.recent_review_decisions(5);
        self.recent_touches = server.recent_agent_touches();
        let mut manifests = server.review_manifests();

        let mut snapshots = HashMap::new();
        for manifest in &manifests {
            for path in &manifest.paths {
                let norm = normalize_workspace_path(path);
                snapshots
                    .entry(norm.clone())
                    .or_insert_with(|| capture_doc_snapshot(server, &norm, &self.recent_touches));
            }
        }
        for item in &mut self.rereview_queue {
            let snap = capture_doc_snapshot(server, &item.path, &self.recent_touches);
            if !snap.fingerprint.is_empty() {
                item.content_fingerprint = snap.fingerprint.clone();
                if snap.revision.is_some() {
                    item.revision = snap.revision;
                }
            }
            snapshots.insert(item.path.clone(), snap);
        }

        let verdicts = &self.verdicts;
        sort_review_queue_by(&mut manifests, |manifest| {
            let risk = classify_paths(&manifest.paths).level;
            let doc_path = manifest.paths.first().map_or("", String::as_str);
            let is_pending =
                effective_verdict_for_manifest_in(verdicts, manifest, &snapshots).is_pending();
            ReviewSortKey {
                risk,
                is_pending,
                doc_path,
                updated_at_ms: manifest.id.get(),
                key: manifest.plan_hash.as_str(),
            }
        });
        self.doc_snapshots = snapshots;
        self.sort_rereview_queue();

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
            self.active_viewport_meta = None;
            self.last_server_error = None;
        } else if plan_changed {
            self.review = ReviewSession::default();
            self.load_selected(server);
            self.last_server_error = selected
                .and_then(|id| server.review_error(id))
                .map(str::to_owned);
        } else if let Some(m) = self.manifests.iter().find(|m| Some(m.id) == self.selected) {
            self.review.update_manifest(m);
            self.sync_viewport_tracker();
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
    #[cfg(test)]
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
                self.diff.toggle_wrap();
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
            ReviewCommand::MarkVerdict(verdict) => {
                if let Some(id) = self.selected
                    && let Some(manifest) = self.manifests.iter().find(|m| m.id == id).cloned()
                {
                    let primary = manifest
                        .paths
                        .first()
                        .map(|p| normalize_workspace_path(p))
                        .unwrap_or_default();
                    if !primary.is_empty() {
                        let snap = capture_doc_snapshot(server, &primary, &self.recent_touches);
                        let fp = if snap.fingerprint.is_empty() {
                            manifest.plan_hash.clone()
                        } else {
                            snap.fingerprint
                        };
                        let pin = VerdictPin::new(
                            &primary,
                            fp,
                            snap.revision,
                            Some(manifest.plan_hash.clone()),
                        );
                        self.verdicts.record_verdict(pin, verdict);
                        self.refresh(server);
                    }
                }
                Vec::new()
            }
            ReviewCommand::MarkRereviewVerdict { path, verdict } => {
                let norm = normalize_workspace_path(&path);
                if let Some(item) = self
                    .rereview_queue
                    .iter()
                    .find(|item| item.path == norm)
                    .cloned()
                {
                    let pin =
                        VerdictPin::new(&item.path, item.content_fingerprint, item.revision, None);
                    self.verdicts.record_verdict(pin, verdict);
                    self.sort_rereview_queue();
                }
                Vec::new()
            }
            ReviewCommand::OpenRereview(path) => vec![ReviewAction::OpenDocument(path)],
            ReviewCommand::RemoveRereview(path) => {
                let norm = normalize_workspace_path(&path);
                self.rereview_queue.retain(|item| item.path != norm);
                Vec::new()
            }
        }
    }

    fn load_selected(&mut self, server: &mut McpServer) {
        let Some(id) = self.selected else {
            self.diff.set_files(Vec::new());
            self.active_viewport_meta = None;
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
                self.active_viewport_meta = None;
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
        self.sync_viewport_tracker();
    }

    fn sync_viewport_tracker(&mut self) {
        let Some(page) = self.review.page() else {
            self.active_viewport_meta = None;
            return;
        };
        let primary = page
            .manifest
            .paths
            .first()
            .map(|p| normalize_workspace_path(p))
            .unwrap_or_else(|| format!("proposal:{}", page.manifest.id.get()));
        let live_fp = self
            .doc_snapshots
            .get(&primary)
            .map_or("", |s| s.fingerprint.as_str());
        let live_rev = self
            .doc_snapshots
            .get(&primary)
            .and_then(|s| s.revision)
            .or(self.selected_base_revision);
        let page_num = self.review.page_number().unwrap_or(1);
        let combined_fp = format!("{}:{}:{page_num}", page.manifest.plan_hash, live_fp);
        let total_blocks = self.diff.total_change_blocks();
        let _ = self
            .viewport_reads
            .tracker_for(&primary, &combined_fp, live_rev, total_blocks);
        self.active_viewport_meta = Some((primary, combined_fp, live_rev, total_blocks));
    }
}

fn capture_doc_snapshot(
    server: &McpServer,
    normalized_path: &str,
    recent_touches: &[AgentTouch],
) -> DocReviewSnapshot {
    let ws = server.workspace();
    let (content, revision) = ws
        .resolve(normalized_path)
        .ok()
        .and_then(|rel| {
            let doc_id = ws.find_open(&rel)?;
            let doc = ws.document(doc_id)?;
            Some((doc.text().to_string(), Some(doc.revision().get())))
        })
        .unwrap_or_else(|| {
            let disk_text =
                std::fs::read_to_string(ws.root().join(normalized_path)).unwrap_or_default();
            (disk_text, None)
        });
    let fingerprint = if content.is_empty() && revision.is_none() {
        String::new()
    } else {
        content_fingerprint(&content)
    };
    let collision = collision_alert_for_doc(normalized_path, recent_touches, &[]);
    DocReviewSnapshot {
        fingerprint,
        revision,
        collision,
    }
}

fn effective_verdict_for_manifest_in(
    verdicts: &VerdictStore,
    manifest: &ProposalManifest,
    snapshots: &HashMap<String, DocReviewSnapshot>,
) -> EffectiveVerdict {
    let Some(first_path) = manifest.paths.first() else {
        return EffectiveVerdict::Pending;
    };
    let norm = normalize_workspace_path(first_path);
    let (fp, rev) = snapshots
        .get(&norm)
        .map(|snap| {
            let fp = if snap.fingerprint.is_empty() {
                manifest.plan_hash.as_str()
            } else {
                snap.fingerprint.as_str()
            };
            (fp, snap.revision)
        })
        .unwrap_or((manifest.plan_hash.as_str(), None));
    verdicts.effective_verdict(&norm, fp, rev)
}

fn localized_risk_reason(reason: RiskReason) -> &'static str {
    if current_locale() == SIMPLIFIED_CHINESE {
        reason.label_zh()
    } else {
        reason.label_en()
    }
}

fn risk_badge_el(risk: RiskAssessment, theme: WorkbenchTheme, kit: &Kit) -> Option<El> {
    let (label, variant) = match risk.level {
        RiskLevel::High => (tr("review.risk_high"), BadgeVariant::Danger),
        RiskLevel::Medium => (tr("review.risk_medium"), BadgeVariant::Warning),
        RiskLevel::Normal => return None,
    };
    let reason = localized_risk_reason(risk.reason);
    Some(
        row()
            .min_w(0.0)
            .shrink()
            .items_center()
            .gap(4.0)
            .child(Badge::new(label).variant(variant).build(kit))
            .child(
                text(reason)
                    .font(theme.caption)
                    .color(theme.muted)
                    .truncate()
                    .min_w(0.0)
                    .shrink(),
            ),
    )
}

fn verdict_badge_el(effective: &EffectiveVerdict, kit: &Kit) -> Option<El> {
    match effective {
        EffectiveVerdict::Pending => None,
        EffectiveVerdict::Active {
            verdict: ReviewVerdict::Approved,
            ..
        } => Some(
            Badge::new(tr("review.verdict_approved"))
                .variant(BadgeVariant::Success)
                .build(kit)
                .key("agent-verdict-approved"),
        ),
        EffectiveVerdict::Active {
            verdict: ReviewVerdict::Dismissed,
            ..
        } => Some(
            Badge::new(tr("review.verdict_dismissed"))
                .variant(BadgeVariant::Neutral)
                .build(kit)
                .key("agent-verdict-dismissed"),
        ),
        EffectiveVerdict::Active {
            verdict: ReviewVerdict::Pending,
            ..
        } => None,
        EffectiveVerdict::Invalidated { .. } => Some(
            Badge::new(tr("review.verdict_invalidated"))
                .variant(BadgeVariant::Warning)
                .build(kit)
                .key("agent-verdict-invalidated"),
        ),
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
    let title = tr_fmt!("review.title", count => pending);

    let mut header_row = row()
        .w_full()
        .items_center()
        .gap(8.0)
        .child(text(title).font(theme.heading_md).color(theme.ink))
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
                    .on_press(move |s: &mut S, tx: &mut Tx| {
                        on_reject_all(s, ReviewCommand::RejectAll, tx)
                    })
                    .build(&kit)
                    .key("agent-review-reject-all"),
            )
            .child(
                Button::new(tr("review.accept_all"))
                    .variant(ButtonVariant::Submit)
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut S, tx: &mut Tx| {
                        on_accept_all(s, ReviewCommand::AcceptAll, tx)
                    })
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
        if panel.recent_decisions.is_empty() && panel.rereview_queue.is_empty() {
            empty = empty.center();
        }
        if !panel.rereview_queue.is_empty() {
            empty = empty.child(render_rereview_queue(
                panel,
                theme,
                &kit,
                on_command.clone(),
            ));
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
                        .on_press(move |s: &mut S, tx: &mut Tx| {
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
        let display_client = AgentAttribution::from_client(&manifest.client).display_name;
        let client_kind =
            tr_fmt!("review.client_kind", client => display_client, kind => manifest.kind);
        let counts = tr_fmt!("review.files_edits", files => manifest.file_count, edits => manifest.edit_count);
        let risk = classify_paths(&manifest.paths);
        let verdict = panel.effective_verdict_for_manifest(manifest);
        let mut card_col = col()
            .w_full()
            .min_w(0.0)
            .gap(4.0)
            .child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .items_center()
                    .justify_between()
                    .gap(6.0)
                    .child(
                        text(client_kind)
                            .font(theme.detail)
                            .color(theme.muted)
                            .truncate()
                            .min_w(0.0)
                            .shrink(),
                    )
                    .child(Badge::new(status_label).variant(status_var).build(kit)),
            )
            .child(
                text(manifest.paths.join(", "))
                    .font(theme.ui_strong)
                    .color(theme.ink)
                    .wrap_anywhere(),
            );
        if risk.level != RiskLevel::Normal || !matches!(verdict, EffectiveVerdict::Pending) {
            let mut meta_badges = row()
                .w_full()
                .min_w(0.0)
                .flex_wrap()
                .items_center()
                .gap(6.0);
            if let Some(rb) = risk_badge_el(risk, theme, kit) {
                meta_badges = meta_badges.child(rb);
            }
            if let Some(vb) = verdict_badge_el(&verdict, kit) {
                meta_badges = meta_badges.child(vb);
            }
            card_col = card_col.child(meta_badges);
        }
        card_col = card_col.child(text(counts).font(theme.detail).color(theme.muted));
        list = list.child(
            button_base(
                format!("agent-proposal-{}", id.get()),
                manifest.paths.join(", "),
                theme,
            )
            .w_full()
            .px(12.0)
            .py(10.0)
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
            .on_press(move |s: &mut S, tx: &mut Tx| cmd(s, ReviewCommand::Select(id), tx))
            .child(card_col),
        );
    }

    if !panel.rereview_queue.is_empty() {
        list = list.child(render_rereview_queue(panel, theme, kit, on_command));
    }

    if !panel.recent_decisions.is_empty() {
        list = list.child(render_decisions(&panel.recent_decisions, theme, kit));
    }
    list.scroll_bar(kit)
}

#[allow(clippy::too_many_arguments)]
fn render_detail_pane<S: 'static>(
    _state: &S,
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
    let display_client = AgentAttribution::from_client(&manifest.client).display_name;
    let risk = classify_paths(&manifest.paths);
    let verdict = panel.effective_verdict_for_manifest(manifest);
    let (mode_cmd, wrap_cmd, tech_cmd, approve_cmd, dismiss_cmd) = (
        on_command.clone(),
        on_command.clone(),
        on_command.clone(),
        on_command.clone(),
        on_command.clone(),
    );

    let mut header_meta = row()
        .w_full()
        .min_w(0.0)
        .flex_wrap()
        .items_center()
        .gap(8.0)
        .child(
            text(tr_fmt!("review.paths", paths => manifest.paths.join(", ")))
                .font(theme.ui)
                .color(theme.ink)
                .truncate()
                .min_w(0.0)
                .shrink(),
        )
        .child(
            Badge::new(display_client)
                .variant(BadgeVariant::Subtle)
                .build(kit),
        )
        .child(Badge::new(status_label).variant(status_var).build(kit));
    if let Some(rb) = risk_badge_el(risk, theme, kit) {
        header_meta = header_meta.child(rb);
    }
    if let Some(vb) = verdict_badge_el(&verdict, kit) {
        header_meta = header_meta.child(vb);
    }
    header_meta = header_meta
        .child(spacer())
        .child(
            Button::new(tr("review.mark_reviewed"))
                .variant(
                    if matches!(
                        verdict,
                        EffectiveVerdict::Active {
                            verdict: ReviewVerdict::Approved,
                            ..
                        }
                    ) {
                        ButtonVariant::Neutral
                    } else {
                        ButtonVariant::Ghost
                    },
                )
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    approve_cmd(s, ReviewCommand::MarkVerdict(ReviewVerdict::Approved), tx)
                })
                .build(kit)
                .key("agent-verdict-approve"),
        )
        .child(
            Button::new(tr("review.mark_dismissed"))
                .variant(
                    if matches!(
                        verdict,
                        EffectiveVerdict::Active {
                            verdict: ReviewVerdict::Dismissed,
                            ..
                        }
                    ) {
                        ButtonVariant::Neutral
                    } else {
                        ButtonVariant::Ghost
                    },
                )
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    dismiss_cmd(s, ReviewCommand::MarkVerdict(ReviewVerdict::Dismissed), tx)
                })
                .build(kit)
                .key("agent-verdict-dismiss"),
        )
        .child(diff_mode_toggle(
            "agent-diff-mode",
            panel.diff.mode(),
            kit,
            move |s: &mut S, mode, tx| mode_cmd(s, ReviewCommand::SetDiffMode(mode), tx),
        ))
        .child(
            Button::new(wrap_label())
                .variant(if panel.diff.wrap() {
                    ButtonVariant::Neutral
                } else {
                    ButtonVariant::Ghost
                })
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut S, tx: &mut Tx| {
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
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    tech_cmd(s, ReviewCommand::ToggleTechnicalDetails, tx)
                })
                .build(kit)
                .key("review-technical"),
        );

    let mut manifest_box = col()
        .key("agent-manifest")
        .w_full()
        .min_w(0.0)
        .px(16.0)
        .py(10.0)
        .gap(6.0)
        .fill(theme.paper)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule)
        .child(header_meta);

    if let Some(collision) = panel.selected_collision() {
        manifest_box = manifest_box.child(render_review_collision_banner(collision, theme));
    }

    let vp_progress = panel.viewport_read_progress();
    if vp_progress.total_units > 0 {
        manifest_box = manifest_box.child(render_viewport_read_bar(&vp_progress, theme));
    }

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
        let hash_line = tr_fmt!("review.plan_hash", hash => manifest.plan_hash);
        let mut meta = format!("ID #{}", manifest.id.get());
        if let Some(base_rev) = panel.selected_base_revision {
            meta.push_str(&format!(" · base rev {base_rev}"));
        }
        if let PreviewStatus::Stale { current: Some(cur) } = manifest.status {
            meta.push_str(&format!(" · current rev {}", cur.get()));
        }
        manifest_box = manifest_box.child(
            sunken_card(theme)
                .key("agent-technical-details")
                .px(10.0)
                .py(8.0)
                .gap(4.0)
                .radius(6.0)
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
        let (diff_get, hdr_get, hdr_mut, vis_mut) = (get.clone(), get, get_mut.clone(), get_mut);
        let (hdr_cmd, hdr_kit) = (on_command.clone(), Rc::clone(kit));
        virtual_diff_view_tracked(
            REVIEW_DIFF_KEY,
            "agent-diff-rows",
            &panel.diff,
            theme,
            kit,
            move |s: &S| &diff_get(s).diff,
            Some(Rc::new(move |s: &S, file_idx: usize, collapsed: bool| {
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
            })),
            Some(Rc::new(move |s: &mut S, range: Range<usize>| {
                vis_mut(s).on_visible_diff_rows(range)
            })),
        )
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
        .on_press(move |s: &mut S, tx: &mut Tx| accept_cmd(s, ReviewCommand::Accept(id), tx));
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
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    prev_cmd(s, ReviewCommand::PreviousPage, tx)
                })
                .build(kit)
                .key("agent-previous"),
        )
        .child(
            text(tr_fmt!("review.page", page => page_num))
                .key("agent-page-indicator")
                .font(theme.detail)
                .color(theme.muted),
        )
        .child(
            Button::new(tr("review.next"))
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .disabled(!panel.review.has_next())
                .on_press(move |s: &mut S, tx: &mut Tx| next_cmd(s, ReviewCommand::NextPage, tx))
                .build(kit)
                .key("agent-next"),
        )
        .child(spacer())
        .child(
            Button::new(tr("review.reject"))
                .variant(ButtonVariant::Danger)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    reject_cmd(s, ReviewCommand::Reject(id), tx)
                })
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
    file: Option<&VirtualDiffFile>,
    navigable: bool,
    theme: WorkbenchTheme,
    kit: &Kit,
    on_toggle: impl Fn(&mut S) + 'static,
    on_reveal: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    let path = hunk
        .map(|h| h.path.as_str())
        .or_else(|| file.map(VirtualDiffFile::path))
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
            let change_text = tr_fmt!(if before_start > 0 || after_start > 0 {
                    "review.continuation"
                } else {
                    "review.change_offset"
                }, edit => (h.edit_index + 1).to_string(), offset => h.start.get());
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
        file.map_or(0, VirtualDiffFile::additions),
        file.map_or(0, VirtualDiffFile::deletions),
    );
    let mut top = row()
        .w_full()
        .items_center()
        .gap(6.0)
        .child(icon_button(
            format!("agent-hunk-toggle-{file_idx}"),
            if collapsed { "▸" } else { "▾" },
            if collapsed { "Expand" } else { "Collapse" },
            20.0,
            theme,
            on_toggle,
        ))
        .child(
            text(path.to_owned())
                .font(theme.heading_sm)
                .color(theme.ink)
                .truncate()
                .shrink(),
        )
        .child(Badge::new(op_label).variant(op_variant).build(kit));

    for stat in diff_stat_badges(adds, dels, theme) {
        top = top.child(stat);
    }
    top = top.child(spacer());
    if navigable {
        top = top.child(
            Button::new(tr("review.show_in_document"))
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(on_reveal)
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
    tr_fmt!(key, start => start, end => start + len, state => state)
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
                tr_fmt!("review.decision_reviewer", client => client.clone(), id => id_short.clone())
            }
        };
        let author = tr_fmt!("review.decision_author", author => decision.author.clone());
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

fn render_review_collision_banner(collision: &CollisionAlertSummary, theme: WorkbenchTheme) -> El {
    let banner = if current_locale() == SIMPLIFIED_CHINESE {
        collision.banner_zh.clone()
    } else {
        collision.banner_en.clone()
    };
    let tone = if collision.has_peer_write {
        theme.error
    } else {
        theme.warning
    };
    row()
        .key("agent-review-collision-banner")
        .role("status")
        .w_full()
        .min_w(0.0)
        .px(10.0)
        .py(6.0)
        .gap(6.0)
        .radius(6.0)
        .items_center()
        .fill(tone.alpha(if theme.dark { 0.16 } else { 0.10 }))
        .border(1.0, tone.alpha(0.32))
        .child(
            icon(&glyphs::WARNING, 13.0)
                .shrink_by(0.0)
                .color(tone)
                .a11y_hidden(),
        )
        .child(
            text(banner)
                .grow(1.0)
                .min_w(0.0)
                .font(theme.detail)
                .color(tone)
                .wrap_anywhere(),
        )
}

fn render_viewport_read_bar(progress: &ViewportReadProgress, theme: WorkbenchTheme) -> El {
    let percent = (progress.ratio * 100.0).round().clamp(0.0, 100.0) as u32;
    let label = if progress.fully_read {
        tr_fmt!("review.viewport_read_complete", total => progress.total_units)
    } else {
        tr_fmt!(
            "review.viewport_read_progress",
            read => progress.read_units,
            total => progress.total_units,
            percent => percent
        )
    };
    let bar_fill = if progress.fully_read {
        theme.saved
    } else {
        theme.accent
    };
    let frac = progress.ratio.clamp(0.0, 1.0);
    col()
        .key("agent-viewport-read-progress")
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .child(
            text(label)
                .font(theme.caption)
                .color(if progress.fully_read {
                    theme.saved
                } else {
                    theme.muted
                })
                .wrap_anywhere(),
        )
        .child(
            row()
                .w_full()
                .h(4.0)
                .radius(2.0)
                .fill(theme.rule.alpha(0.35))
                .child(el().h(4.0).grow(frac).min_w(0.0).radius(2.0).fill(bar_fill))
                .child(el().h(4.0).grow(1.0 - frac).min_w(0.0)),
        )
}

fn render_rereview_queue<S: 'static>(
    panel: &ReviewState,
    theme: WorkbenchTheme,
    kit: &Kit,
    on_command: impl Fn(&mut S, ReviewCommand, &mut Tx) + Clone + 'static,
) -> El {
    let mut section = col()
        .key("agent-rereview-queue")
        .w_full()
        .min_w(0.0)
        .pt(6.0)
        .gap(6.0)
        .child(
            text(tr("review.rereview_queue_title"))
                .font(theme.detail)
                .color(theme.muted),
        );
    for (idx, item) in panel.rereview_queue.iter().enumerate() {
        let verdict = panel.effective_verdict_for_rereview(item);
        let (path_open, path_approve, path_dismiss, path_rm) = (
            item.path.clone(),
            item.path.clone(),
            item.path.clone(),
            item.path.clone(),
        );
        let (cmd_open, cmd_approve, cmd_dismiss, cmd_rm) = (
            on_command.clone(),
            on_command.clone(),
            on_command.clone(),
            on_command.clone(),
        );
        let mut badge_row = row()
            .w_full()
            .min_w(0.0)
            .flex_wrap()
            .items_center()
            .gap(6.0);
        if let Some(ver) = item.version {
            badge_row = badge_row.child(
                Badge::new(format!("v{ver}"))
                    .variant(BadgeVariant::Accent)
                    .mono()
                    .build(kit),
            );
        }
        if let Some(rb) = risk_badge_el(item.risk, theme, kit) {
            badge_row = badge_row.child(rb);
        }
        if let Some(vb) = verdict_badge_el(&verdict, kit) {
            badge_row = badge_row.child(vb);
        }
        let actions_row = row()
            .w_full()
            .min_w(0.0)
            .flex_wrap()
            .items_center()
            .gap(4.0)
            .child(
                Button::new(tr("review.mark_reviewed"))
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut S, tx: &mut Tx| {
                        cmd_approve(
                            s,
                            ReviewCommand::MarkRereviewVerdict {
                                path: path_approve.clone(),
                                verdict: ReviewVerdict::Approved,
                            },
                            tx,
                        )
                    })
                    .build(kit)
                    .key(format!("rereview-approve-{idx}")),
            )
            .child(
                Button::new(tr("review.mark_dismissed"))
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut S, tx: &mut Tx| {
                        cmd_dismiss(
                            s,
                            ReviewCommand::MarkRereviewVerdict {
                                path: path_dismiss.clone(),
                                verdict: ReviewVerdict::Dismissed,
                            },
                            tx,
                        )
                    })
                    .build(kit)
                    .key(format!("rereview-dismiss-{idx}")),
            )
            .child(
                Button::new(tr("review.rereview_open_doc"))
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut S, tx: &mut Tx| {
                        cmd_open(s, ReviewCommand::OpenRereview(path_open.clone()), tx)
                    })
                    .build(kit)
                    .key(format!("rereview-open-{idx}")),
            )
            .child(
                Button::new(tr("review.rereview_remove"))
                    .variant(ButtonVariant::GhostMuted)
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut S, tx: &mut Tx| {
                        cmd_rm(s, ReviewCommand::RemoveRereview(path_rm.clone()), tx)
                    })
                    .build(kit)
                    .key(format!("rereview-remove-{idx}")),
            );
        section = section.child(
            col()
                .key(format!("agent-rereview-item-{idx}"))
                .w_full()
                .min_w(0.0)
                .px(10.0)
                .py(8.0)
                .gap(4.0)
                .radius(8.0)
                .fill(theme.paper)
                .border(1.0, theme.rule)
                .child(
                    text(item.title.clone())
                        .font(theme.ui_strong)
                        .color(theme.ink)
                        .wrap_anywhere(),
                )
                .child(
                    text(item.path.clone())
                        .font(theme.detail)
                        .color(theme.muted)
                        .wrap_anywhere(),
                )
                .child(badge_row)
                .child(actions_row),
        );
    }
    section
}

#[cfg(test)]
#[path = "review_tests.rs"]
mod tests;
