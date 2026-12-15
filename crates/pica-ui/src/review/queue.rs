use std::collections::HashMap;

use pica_export::CancelToken;
use pica_mcp::{McpError, McpServer, PreviewStatus, ProposalId, ProposalOutcome};
use pica_workbench::review_engine::{
    ReviewSortKey, VerdictPin, classify_paths, normalize_workspace_path, sort_review_queue_by,
};
use pica_workbench::{ReviewError, ReviewSession};

use crate::i18n::tr;

use super::state::ReviewState;
use super::types::{
    CompletedExportApproval, RenameUpdateSummary, ReviewAction, ReviewCommand, file_diffs_for_page,
    partial_rename_notice,
};
use super::view_widgets::{
    base_revision_of, capture_doc_snapshot, effective_verdict_for_manifest_in, review_error_text,
    verify_review,
};

impl ReviewState {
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
                    .or_insert_with(|| capture_doc_snapshot(server, &norm));
            }
        }
        for item in &mut self.rereview_queue {
            let snap = capture_doc_snapshot(server, &item.path);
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
            ReviewCommand::DismissCollision { path, fingerprint } => {
                self.dismissed_collisions
                    .insert(normalize_workspace_path(&path), fingerprint);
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
                        let snap = capture_doc_snapshot(server, &primary);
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
