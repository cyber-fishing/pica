use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::mpsc::{self, Receiver, Sender};

use pica_export::CancelToken;
use pica_mcp::{
    AgentTouch, McpServer, PreviewStatus, ProposalId, ProposalManifest, ReviewDecision,
};
use pica_workbench::review_engine::{
    EffectiveVerdict, ReviewSortKey, VerdictStore, ViewportReadProgress, ViewportReadStore,
    classify_path, content_fingerprint, normalize_workspace_path, sort_review_queue_by,
};
use pica_workbench::{PanelGate, ReviewSession};
use rune::Waker;

use crate::diff_ui::VirtualDiffState;
use crate::i18n::tr;

use super::types::{
    CompletedExportApproval, DocReviewSnapshot, QueuedRereviewItem, RenameUpdateSummary,
};
use super::view_widgets::effective_verdict_for_manifest_in;

/// Main-pane Agent Review Center state wrapping [`ReviewSession`], [`PanelGate`],
/// [`VirtualDiffState`], [`VerdictStore`], and [`ViewportReadStore`].
pub(crate) struct ReviewState {
    pub(super) enabled: bool,
    pub(super) gate: PanelGate,
    pub(super) review: ReviewSession,
    pub(super) diff: VirtualDiffState,
    pub(super) manifests: Vec<ProposalManifest>,
    pub(super) doc_snapshots: HashMap<String, DocReviewSnapshot>,
    pub(super) recent_touches: Vec<AgentTouch>,
    pub(super) verdicts: VerdictStore,
    pub(super) viewport_reads: ViewportReadStore,
    pub(super) active_viewport_meta: Option<(String, String, Option<u64>, usize)>,
    pub(super) rereview_queue: Vec<QueuedRereviewItem>,
    pub(super) pending_badge: usize,
    pub(super) recent_decisions: Vec<ReviewDecision>,
    pub(super) selected: Option<ProposalId>,
    pub(super) selected_base_revision: Option<u64>,
    pub(super) exporting: HashSet<ProposalId>,
    pub(super) export_cancels: HashMap<ProposalId, CancelToken>,
    pub(super) export_tx: Sender<CompletedExportApproval>,
    pub(super) export_rx: Receiver<CompletedExportApproval>,
    pub(super) waker: Option<Waker>,
    pub(super) technical_details: bool,
    pub(super) error: Option<String>,
    pub(super) last_server_error: Option<String>,
    pub(super) rename_summary: Option<RenameUpdateSummary>,
    pub(super) dismissed_collisions: HashMap<String, String>,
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
            dismissed_collisions: HashMap::new(),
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
        verdict: pica_workbench::review_engine::ReviewVerdict,
    ) {
        let pin = pica_workbench::review_engine::VerdictPin::for_content(
            doc_path,
            content,
            revision,
            hunk_fingerprint,
        );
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

    /// Active multi-agent collision alert for the currently selected proposal, evaluated against
    /// real wall-clock time and excluding manually dismissed occurrences (#535).
    #[must_use]
    pub(crate) fn selected_collision(
        &self,
    ) -> Option<(String, crate::agent_inline_review::ActiveCollisionAlert)> {
        let id = self.selected?;
        let manifest = self.manifests.iter().find(|m| m.id == id)?;
        let now_ms = crate::agent_inline_review::current_epoch_ms();
        manifest.paths.iter().find_map(|path| {
            let norm = normalize_workspace_path(path);
            let alert = crate::agent_inline_review::evaluate_collision_alert_at(
                &norm,
                &self.recent_touches,
                &[],
                now_ms,
                pica_mcp::DEFAULT_COLLISION_WINDOW_MS,
                Some(crate::agent_inline_review::PASSIVE_COLLISION_DISPLAY_TTL_MS),
            )?;
            if !alert.summary.has_peer_write {
                return None;
            }
            let dismissed = self
                .dismissed_collisions
                .get(&norm)
                .is_some_and(|saved| saved == &alert.fingerprint);
            (!dismissed).then_some((norm, alert))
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

    pub(super) fn sort_rereview_queue(&mut self) {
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
}
