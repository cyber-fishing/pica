//! The shared workspace entity the views read documents through.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use gpui::{Context, EventEmitter};
use pica_buffer::{Revision, SelectionSet};
use pica_editor::{DocumentSession, PaneId, PaneState};
use pica_markdown::{CodeActionKind, Diagnostic, DiagnosticSet};
use pica_mcp::{
    AgentChange, LiveMessage, McpError, McpServer, PreviewStatus, ProposalId, ProposalManifest,
    ProposalOutcome, ProposalPreviewPage, ServerConfig,
};
use pica_workspace::{
    DocumentId, PreparedSafeFix, ScanCancel, WorkspaceDiagnosticFile, WorkspaceFixError,
    WorkspaceFixOutcome, WorkspaceFixReport, WorkspacePath, WorkspaceSession,
};

use crate::memory::release_freed_memory;
use crate::task_center::{Completion, Progress, Scope, TaskHandle, TaskKind};

/// What a [`WorkspaceModel`] announces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelEvent {
    /// The text of a document changed (commit, undo or redo, or any other
    /// mutation made through [`WorkspaceModel::update_document`]); every view
    /// of it must repaint.
    DocumentChanged(DocumentId),
    /// A real Agent transaction committed. Ranges and origin come from the MCP
    /// write path, never inferred from this revision comparison.
    AgentActivity(AgentChange),
    /// Background diagnostics are ready for the current document revision.
    DiagnosticsChanged(DocumentId),
    /// The set of Agent proposals waiting for human review changed.
    ReviewChanged,
    /// Initialized-client count or the latest transport error changed.
    LiveStatusChanged,
    /// A socket session ended. Editors clear transient Agent decorations;
    /// pending proposals and document history deliberately remain.
    LiveSessionEnded(u64),
}

/// A gpui entity owning the [`WorkspaceSession`].
///
/// The `Rope` inside the session stays the only copy of document text: views
/// read it through [`WorkspaceModel::document`] and never cache it.
pub struct WorkspaceModel {
    server: McpServer,
    task_center: Option<gpui::WeakEntity<crate::task_center::TaskCenter>>,
    analysis: HashMap<DocumentId, (Revision, Arc<DiagnosticSet>)>,
    analysis_pending: HashMap<DocumentId, PendingAnalysis>,
    analysis_cancelled: HashMap<DocumentId, Revision>,
    latest_agent_activity: Option<AgentChange>,
    last_live_error: Option<String>,
}

struct PendingAnalysis {
    revision: Revision,
    cancel: ScanCancel,
    superseded: bool,
}

struct LiveSnapshot {
    documents: HashMap<DocumentId, (Revision, WorkspacePath)>,
    review_generation: u64,
    live_clients: usize,
}

impl EventEmitter<ModelEvent> for WorkspaceModel {}

/// A local review failure which must be detected before the server's apply gate.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum ReviewError {
    /// The reviewer has not reached the terminal page of this exact plan by
    /// following its continuation cursors sequentially.
    #[error("review every page of proposal {0:?} sequentially before accepting it")]
    ReviewIncomplete(ProposalId),
    /// The document revision changed after the proposal was captured.
    #[error("proposal {0:?} is stale; recreate it from the current revision")]
    Stale(ProposalId),
    /// The server's proposal, cursor, revision or disk gate rejected the action.
    #[error(transparent)]
    Mcp(#[from] McpError),
}

#[derive(Clone, Debug)]
struct ReviewCursor {
    number: usize,
    cursor: Option<String>,
}

/// The bounded browsing state for one selected proposal.
///
/// Only the current page and opaque cursors are retained. A terminal review is
/// valid exclusively for the `(ProposalId, plan_hash)` which produced it. The
/// mutation methods are crate-private: callers outside the UI cannot manufacture
/// an approval without driving the actual page flow.
#[derive(Clone, Debug, Default)]
pub struct ReviewSession {
    page: Option<ProposalPreviewPage>,
    history: VecDeque<ReviewCursor>,
    current: usize,
    terminal: Option<(ProposalId, String)>,
}

impl ReviewSession {
    /// Maximum number of opaque page positions retained for Previous/Next.
    pub const CURSOR_HISTORY_LIMIT: usize = 64;

    /// The current exact preview page, if a proposal is selected and loaded.
    #[must_use]
    pub fn page(&self) -> Option<&ProposalPreviewPage> {
        self.page.as_ref()
    }

    /// One-based position in the sequentially visited page stream.
    #[must_use]
    pub fn page_number(&self) -> Option<usize> {
        self.history.get(self.current).map(|entry| entry.number)
    }

    /// Number of retained opaque cursors, bounded by [`Self::CURSOR_HISTORY_LIMIT`].
    #[must_use]
    pub fn cursor_history_len(&self) -> usize {
        self.history.len()
    }

    /// Whether Previous can load an earlier exact page.
    #[must_use]
    pub fn has_previous(&self) -> bool {
        self.current > 0
    }

    /// Whether Next can load a later page or revisit a retained forward page.
    #[must_use]
    pub fn has_next(&self) -> bool {
        self.current + 1 < self.history.len()
            || self
                .page
                .as_ref()
                .is_some_and(|page| page.next_cursor.is_some())
    }

    /// Whether the terminal page was reached for this exact proposal and plan.
    #[must_use]
    pub fn is_complete_for(&self, id: ProposalId, plan_hash: &str) -> bool {
        self.terminal
            .as_ref()
            .is_some_and(|(reviewed, hash)| *reviewed == id && hash == plan_hash)
    }

    pub(crate) fn start(&mut self, page: ProposalPreviewPage) {
        self.history.clear();
        self.history.push_back(ReviewCursor {
            number: 1,
            cursor: None,
        });
        self.current = 0;
        self.terminal = None;
        self.page = Some(page);
        self.record_terminal();
    }

    fn record_terminal(&mut self) {
        if let Some(page) = self.page.as_ref().filter(|page| page.next_cursor.is_none()) {
            self.terminal = Some((page.manifest.id, page.manifest.plan_hash.clone()));
        }
    }

    pub(crate) fn update_manifest(&mut self, manifest: &ProposalManifest) {
        if let Some(page) = self.page.as_mut().filter(|page| {
            page.manifest.id == manifest.id && page.manifest.plan_hash == manifest.plan_hash
        }) {
            page.manifest = manifest.clone();
        }
    }

    pub(crate) fn next_cursor(&self) -> Option<String> {
        self.history
            .get(self.current + 1)
            .and_then(|entry| entry.cursor.clone())
            .or_else(|| self.page.as_ref().and_then(|page| page.next_cursor.clone()))
    }

    pub(crate) fn previous_cursor(&self) -> Option<Option<String>> {
        self.current
            .checked_sub(1)
            .and_then(|previous| self.history.get(previous))
            .map(|entry| entry.cursor.clone())
    }

    pub(crate) fn advance(&mut self, page: ProposalPreviewPage) {
        if self.current + 1 < self.history.len() {
            self.current += 1;
        } else {
            let number = self.page_number().unwrap_or(0) + 1;
            let cursor = self.page.as_ref().and_then(|page| page.next_cursor.clone());
            self.history.push_back(ReviewCursor { number, cursor });
            if self.history.len() > Self::CURSOR_HISTORY_LIMIT {
                self.history.pop_front();
            } else {
                self.current += 1;
            }
        }
        self.page = Some(page);
        self.record_terminal();
    }

    pub(crate) fn go_back(&mut self, page: ProposalPreviewPage) {
        self.current = self.current.saturating_sub(1);
        self.page = Some(page);
    }
}

impl Drop for WorkspaceModel {
    fn drop(&mut self) {
        for pending in self.analysis_pending.values() {
            pending.cancel.cancel();
        }
    }
}

impl WorkspaceModel {
    /// Wraps an opened workspace.
    #[must_use]
    pub fn new(session: WorkspaceSession) -> Self {
        Self::with_server(McpServer::new(session, ServerConfig::default()))
    }

    /// Wraps an explicitly configured server. The desktop uses this to expose
    /// the exact same open documents to local users and Live-Attached agents.
    #[must_use]
    pub fn with_server(mut server: McpServer) -> Self {
        server.enable_live();
        Self {
            server,
            task_center: None,
            analysis: HashMap::new(),
            analysis_pending: HashMap::new(),
            analysis_cancelled: HashMap::new(),
            latest_agent_activity: None,
            last_live_error: None,
        }
    }

    pub(crate) fn task_center(&self) -> Option<gpui::Entity<crate::task_center::TaskCenter>> {
        self.task_center
            .as_ref()
            .and_then(gpui::WeakEntity::upgrade)
    }

    pub(crate) fn set_task_center(
        &mut self,
        center: &gpui::Entity<crate::task_center::TaskCenter>,
    ) {
        self.task_center = Some(center.downgrade());
    }

    /// The workspace, for file-tree style queries.
    #[must_use]
    pub fn session(&self) -> &WorkspaceSession {
        self.server.workspace()
    }

    /// The workspace for operations that open, close or save documents. Text
    /// changes must go through [`WorkspaceModel::update_document`] instead so
    /// views are told.
    pub fn session_mut(&mut self) -> &mut WorkspaceSession {
        self.server.workspace_mut()
    }

    /// An open document.
    #[must_use]
    pub fn document(&self, id: DocumentId) -> Option<&DocumentSession> {
        self.server.workspace().document(id)
    }

    /// Releases the last tab's document, its diagnostic results and any
    /// pending delivery of background analysis.
    pub fn close_document(&mut self, id: DocumentId) {
        if let Some(pending) = self.analysis_pending.remove(&id) {
            pending.cancel.cancel();
        }
        self.analysis_cancelled.remove(&id);
        self.analysis.remove(&id);
        let closed = self.server.workspace_mut().close_document(id);
        if closed.is_some() && self.server.workspace().open_documents().next().is_none() {
            release_freed_memory();
        }
    }

    /// Returns the current revision's diagnostics, queuing background work
    /// if necessary. Pending or closed documents return `None`.
    pub fn diagnostics(
        &mut self,
        id: DocumentId,
        cx: &mut Context<Self>,
    ) -> Option<Arc<DiagnosticSet>> {
        if !crate::sidebar::CHECKS_PLUGIN.enabled(cx) {
            return None;
        }
        let revision = self.document(id)?.revision();
        if let Some((cached, diagnostics)) = self.analysis.get(&id)
            && *cached == revision
        {
            return Some(Arc::clone(diagnostics));
        }
        self.analysis.remove(&id);
        self.ensure_analysis(id, cx);
        None
    }

    pub(crate) fn stop_analysis(&mut self) {
        for (_, pending) in self.analysis_pending.drain() {
            pending.cancel.cancel();
        }
        self.analysis.clear();
        self.analysis_cancelled.clear();
    }

    pub(crate) fn has_diagnostics(&self, id: DocumentId) -> bool {
        self.analysis
            .get(&id)
            .is_some_and(|(_, diagnostics)| !diagnostics.is_empty())
    }

    fn ensure_analysis(&mut self, id: DocumentId, cx: &mut Context<Self>) {
        if !crate::sidebar::CHECKS_PLUGIN.enabled(cx) {
            return;
        }
        let Some(revision) = self.document(id).map(DocumentSession::revision) else {
            return;
        };
        if let Some(pending) = self.analysis_pending.get_mut(&id) {
            if pending.revision != revision && !pending.cancel.is_cancelled() {
                pending.superseded = true;
                pending.cancel.cancel();
            }
            // Wait for this worker to return before launching the newest revision.
            return;
        }
        if self.analysis_cancelled.get(&id) == Some(&revision) {
            return;
        }
        let Some(snapshot) = self.session().analysis_snapshot(id) else {
            return;
        };
        self.analysis_cancelled.remove(&id);
        let lint = self.session().lint_config().clone();
        let cancel = ScanCancel::new();
        let stop = cancel.clone();
        let task = TaskHandle::start(
            self.task_center(),
            TaskKind::Check,
            Scope::Document(id),
            crate::i18n::tr("tasks.document_check").to_string(),
            Progress::Indeterminate,
            move || stop.cancel(),
            cx,
        );
        self.analysis_pending.insert(
            id,
            PendingAnalysis {
                revision,
                cancel: cancel.clone(),
                superseded: false,
            },
        );
        let worker_cancel = cancel.clone();
        cx.spawn(async move |this, cx| {
            let report = cx
                .background_executor()
                .spawn(async move { snapshot.check_cancellable(&lint, &worker_cancel) })
                .await;
            let cancelled = cancel.is_cancelled();
            if let Some(task) = task {
                let outcome = if cancelled {
                    Completion::Cancelled
                } else {
                    Completion::Succeeded
                };
                cx.update(|cx| task.finish_simple(outcome, String::new(), cx));
            }
            let _ = this.update(cx, |model, cx| {
                let Some(active) = model
                    .analysis_pending
                    .get(&id)
                    .filter(|active| active.cancel.same_operation(&cancel))
                else {
                    return;
                };
                let superseded = active.superseded;
                model.analysis_pending.remove(&id);
                let Some(current) = model.document(id).map(DocumentSession::revision) else {
                    return;
                };
                // Undo may have restored the superseded job's exact revision.
                if superseded || current != revision {
                    model.ensure_analysis(id, cx);
                    return;
                }
                if cancelled {
                    model.analysis_cancelled.insert(id, revision);
                    cx.notify();
                    return;
                }
                if let Some(report) = report {
                    model
                        .analysis
                        .insert(id, (revision, Arc::new(report.diagnostics)));
                    cx.emit(ModelEvent::DiagnosticsChanged(id));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The shared MCP server and the Live workspace's proposal store.
    #[must_use]
    pub fn server(&self) -> &McpServer {
        &self.server
    }

    /// The most recent actual Agent transaction, including save status.
    #[must_use]
    pub fn latest_agent_activity(&self) -> Option<&AgentChange> {
        self.latest_agent_activity.as_ref()
    }

    /// The latest desktop Live transport/dispatch error, if any.
    #[must_use]
    pub fn last_live_error(&self) -> Option<&str> {
        self.last_live_error.as_deref()
    }

    /// Records an IPC/workspace error on the GPUI foreground thread.
    pub fn report_live_error(&mut self, error: impl Into<String>, cx: &mut Context<Self>) {
        self.last_live_error = Some(error.into());
        cx.emit(ModelEvent::LiveStatusChanged);
        cx.notify();
    }

    /// Updates only the current write strategy.
    pub fn set_mcp_mode(&mut self, mode: pica_mcp::WriteMode) {
        self.server.set_mode(mode);
    }

    /// Updates the committed Live write and review policy.
    pub fn set_mcp_policy(&mut self, mode: pica_mcp::WriteMode, allow_agent_review: bool) {
        self.set_mcp_mode(mode);
        self.server.set_agent_review(allow_agent_review);
    }

    /// Handles one Live-Attached JSON-RPC message against the very session the
    /// editor displays, then announces every changed open document. The caller
    /// must be on the GPUI foreground thread; socket threads only carry bytes.
    /// This compatibility entry point uses one legacy client session.
    pub fn handle_live_message(&mut self, line: &str, cx: &mut Context<Self>) -> Option<String> {
        self.handle_live_session(0, line, cx)
    }

    /// Handles one message with independent per-client initialize/client-info
    /// state while sharing the exact workspace and review store.
    pub fn handle_live_session(
        &mut self,
        session: u64,
        line: &str,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let before = self.live_snapshot();
        let response = self.server.handle_live_message(session, line);
        self.broadcast_live(before, cx);
        response
    }

    pub(crate) fn capture_live_fix(
        &mut self,
        file: pica_mcp::LiveFixFile,
        cx: &mut Context<Self>,
    ) -> Result<pica_mcp::LiveFixJob, serde_json::Value> {
        let before = self.live_snapshot();
        let result = self.server.capture_live_fix(file);
        self.broadcast_live(before, cx);
        result
    }

    pub(crate) fn complete_live_fix(
        &mut self,
        session: u64,
        agent: &pica_mcp::LiveAgent,
        fix: pica_mcp::LivePreparedFix,
        cx: &mut Context<Self>,
    ) -> serde_json::Value {
        let before = self.live_snapshot();
        let result = self.server.complete_live_fix(session, agent, fix);
        self.broadcast_live(before, cx);
        result
    }

    pub(crate) fn complete_live_export(
        &mut self,
        session: u64,
        agent: pica_mcp::LiveAgent,
        completed: pica_mcp::LiveExportResult,
        cx: &mut Context<Self>,
    ) -> (String, Option<String>) {
        let before = self.live_snapshot();
        let result = self.server.complete_live_export(session, agent, completed);
        self.broadcast_live(before, cx);
        result
    }

    pub(crate) fn complete_live_rename(
        &mut self,
        session: u64,
        agent: &pica_mcp::LiveAgent,
        completed: pica_mcp::LiveRenameResult,
        cx: &mut Context<Self>,
    ) -> (String, bool) {
        let before = self.live_snapshot();
        let result = self.server.complete_live_rename(session, agent, completed);
        self.broadcast_live(before, cx);
        result
    }

    /// Defers immutable, disk-scanning Live reads while preserving the same
    /// per-client lifecycle and broadcasting any foreground changes.
    pub fn defer_live_session(
        &mut self,
        session: u64,
        agent: pica_mcp::LiveAgent,
        line: &str,
        cx: &mut Context<Self>,
    ) -> LiveMessage {
        let before = self.live_snapshot();
        let response = self.server.handle_live_message_as(session, agent, line);
        self.broadcast_live(before, cx);
        response
    }

    /// Publishes a completed background scan through the current Live gate.
    pub fn complete_live_diagnostics(&mut self, report: pica_mcp::LiveDiagnosticsReport) -> String {
        self.server.complete_live_diagnostics(report)
    }

    /// Releases a disconnected client's lifecycle state without discarding any
    /// proposal that still awaits human review.
    pub fn end_live_session(&mut self, session: u64, cx: &mut Context<Self>) {
        if self.server.end_live_session(session) {
            cx.emit(ModelEvent::LiveSessionEnded(session));
            cx.emit(ModelEvent::LiveStatusChanged);
            cx.notify();
        }
    }

    pub(crate) fn end_all_live_sessions(&mut self, cx: &mut Context<Self>) {
        for session in self.server.end_all_live_sessions() {
            cx.emit(ModelEvent::LiveSessionEnded(session));
        }
        self.server.clear_live_editor();
        self.last_live_error = None;
        cx.emit(ModelEvent::LiveStatusChanged);
        cx.notify();
    }

    /// Updates the Live-only active editor snapshot without touching text.
    pub fn set_live_editor(
        &mut self,
        document: DocumentId,
        selections: &SelectionSet,
        visible_lines: Option<std::ops::Range<u64>>,
    ) {
        self.server
            .set_live_editor(document, selections, visible_lines);
    }

    /// Clears the Live-only active editor snapshot.
    pub fn clear_live_editor(&mut self) {
        self.server.clear_live_editor();
    }

    /// Takes a validated navigation effect for the workbench to execute.
    pub fn take_reveal(&mut self) -> Option<pica_mcp::RevealRequest> {
        self.server.take_reveal()
    }

    /// Complete lightweight manifests for every pending human review.
    pub fn review_manifests(&mut self) -> Vec<ProposalManifest> {
        self.server.review_manifests()
    }

    /// Loads one exact, bounded preview page without changing review progress.
    /// [`ReviewSession`] records terminal completion only through the panel's
    /// sequential Previous/Next navigation.
    ///
    /// # Errors
    ///
    /// Returns the server's proposal, cursor or exact-review-base failure.
    pub fn review_preview_page(
        &mut self,
        id: ProposalId,
        cursor: Option<&str>,
    ) -> Result<ProposalPreviewPage, McpError> {
        self.server.review_preview_page(id, cursor)
    }

    /// Accepts one fully reviewed proposal through the server's hash,
    /// revision and disk gates, then invalidates all affected editor panes.
    /// Incomplete, wrong-hash and stale requests return before calling the
    /// server's apply path. A post-commit save error remains a successful,
    /// dirty in-memory edit and is returned in the outcome.
    ///
    /// # Errors
    ///
    /// Returns [`ReviewError::ReviewIncomplete`] until `review` reached the
    /// terminal page for this exact `(id, expected_plan_hash)`, or the visible
    /// stale/proposal/revision/disk failure.
    pub fn accept_proposal(
        &mut self,
        id: ProposalId,
        expected_plan_hash: &str,
        review: &ReviewSession,
        cx: &mut Context<Self>,
    ) -> Result<ProposalOutcome, ReviewError> {
        self.verify_review(id, expected_plan_hash, review)?;
        let before = self.live_snapshot();
        let result = self
            .server
            .accept_proposal(id, expected_plan_hash)
            .map_err(ReviewError::from);
        self.broadcast_live(before, cx);
        result
    }

    fn verify_review(
        &mut self,
        id: ProposalId,
        expected_plan_hash: &str,
        review: &ReviewSession,
    ) -> Result<(), ReviewError> {
        let manifest = self
            .server
            .review_manifests()
            .into_iter()
            .find(|manifest| manifest.id == id)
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

    pub(crate) fn prepare_export_approval(
        &mut self,
        id: ProposalId,
        expected_plan_hash: &str,
        review: &ReviewSession,
    ) -> Result<Option<pica_mcp::ExportApprovalJob>, ReviewError> {
        self.verify_review(id, expected_plan_hash, review)?;
        Ok(self
            .server
            .prepare_export_approval(id, expected_plan_hash)?)
    }

    pub(crate) fn complete_export_approval(
        &mut self,
        prepared: pica_mcp::ExportApprovalResult,
        cx: &mut Context<Self>,
    ) -> Result<ProposalOutcome, ReviewError> {
        let before = self.live_snapshot();
        let outcome = self
            .server
            .complete_export_approval(prepared)
            .map_err(ReviewError::from);
        self.broadcast_live(before, cx);
        outcome
    }

    /// Rejects and removes a proposal without changing document text.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::ProposalNotFound`] when it was already resolved.
    pub fn reject_proposal(
        &mut self,
        id: ProposalId,
        cx: &mut Context<Self>,
    ) -> Result<(), McpError> {
        let before = self.live_snapshot();
        let result = self.server.reject_proposal(id);
        self.broadcast_live(before, cx);
        result
    }

    fn live_snapshot(&self) -> LiveSnapshot {
        let documents = self
            .server
            .workspace()
            .open_documents()
            .filter_map(|(id, path)| {
                self.server
                    .workspace()
                    .document(id)
                    .map(|document| (id, (document.revision(), path.clone())))
            })
            .collect();
        LiveSnapshot {
            documents,
            review_generation: self.server.review_generation(),
            live_clients: self.server.live_client_count(),
        }
    }

    fn broadcast_live(&mut self, before: LiveSnapshot, cx: &mut Context<Self>) {
        let after = self.live_snapshot();
        let agent_changes = self.server.take_agent_changes();
        let cleared_error = self.last_live_error.take().is_some();
        let mut changed = false;
        for (id, previous) in &before.documents {
            if after.documents.get(id) != Some(previous) {
                cx.emit(ModelEvent::DocumentChanged(*id));
                changed = true;
            }
        }
        for id in after.documents.keys() {
            if !before.documents.contains_key(id) {
                cx.emit(ModelEvent::DocumentChanged(*id));
                changed = true;
            }
        }
        if before.review_generation != after.review_generation {
            cx.emit(ModelEvent::ReviewChanged);
            changed = true;
        }
        for activity in agent_changes
            .into_iter()
            .filter(|activity| activity.client().is_some() && !activity.edits.is_empty())
        {
            self.latest_agent_activity = Some(activity.clone());
            cx.emit(ModelEvent::AgentActivity(activity));
            changed = true;
        }
        if before.live_clients != after.live_clients || cleared_error {
            cx.emit(ModelEvent::LiveStatusChanged);
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }

    /// Restores a crash draft through the workspace recovery gate and announces
    /// the resulting dirty transaction to every attached pane.
    ///
    /// # Errors
    ///
    /// Returns recovery validation, disk-base or transaction failures. Nothing
    /// is saved automatically.
    pub fn restore_recovery(
        &mut self,
        store: &pica_workspace::RecoveryStore,
        draft: &pica_workspace::RecoveryDraft,
        cx: &mut Context<Self>,
    ) -> Result<DocumentId, pica_workspace::RecoveryError> {
        let id = store.restore(self.server.workspace_mut(), draft)?;
        cx.emit(ModelEvent::DocumentChanged(id));
        cx.notify();
        Ok(id)
    }

    /// Applies stable per-file workspace fixes and announces only changed open
    /// documents. Disk-only successes were atomically saved by the workspace.
    #[must_use]
    pub fn apply_workspace_fixes(
        &mut self,
        files: &[WorkspaceDiagnosticFile],
        cx: &mut Context<Self>,
    ) -> WorkspaceFixReport {
        let report = self
            .server
            .workspace_mut()
            .apply_safe_workspace_fixes_report(files);
        self.announce_fixed_documents(report.changed_documents(), cx);
        report
    }

    pub(crate) fn apply_prepared_safe_fix(
        &mut self,
        file: &WorkspaceDiagnosticFile,
        prepared: PreparedSafeFix,
        cx: &mut Context<Self>,
    ) -> Result<WorkspaceFixOutcome, WorkspaceFixError> {
        let outcome = self.session_mut().apply_prepared_safe_fix(file, prepared)?;
        self.announce_fixed_documents(outcome.document.into_iter().collect(), cx);
        Ok(outcome)
    }

    /// Applies one fresh structured action to a scanned open or disk-only file.
    ///
    /// # Errors
    ///
    /// Returns the workspace's source/revision, action or atomic-save failure.
    pub fn apply_workspace_quickfix(
        &mut self,
        file: &WorkspaceDiagnosticFile,
        diagnostic: &Diagnostic,
        action: CodeActionKind,
        cx: &mut Context<Self>,
    ) -> Result<WorkspaceFixOutcome, WorkspaceFixError> {
        let result = self
            .server
            .workspace_mut()
            .apply_workspace_quickfix(file, diagnostic, action);
        if let Ok(outcome) = &result {
            self.announce_fixed_documents(outcome.document.into_iter().collect(), cx);
        }
        result
    }

    fn announce_fixed_documents(&mut self, documents: Vec<DocumentId>, cx: &mut Context<Self>) {
        if documents.is_empty() {
            return;
        }
        for id in documents {
            cx.emit(ModelEvent::DocumentChanged(id));
        }
        cx.notify();
    }

    /// Runs `edit` on an open document, then emits
    /// [`ModelEvent::DocumentChanged`] and notifies observers. Returns `None`
    /// (and emits nothing) when `id` is not open.
    pub fn update_document<R>(
        &mut self,
        id: DocumentId,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut DocumentSession) -> R,
    ) -> Option<R> {
        let result = edit(self.server.workspace_mut().document_mut(id)?);
        cx.emit(ModelEvent::DocumentChanged(id));
        cx.notify();
        Some(result)
    }

    /// Runs `edit` on one pane of a document without announcing anything:
    /// pane state (selections, scroll anchor, measured heights) belongs to its
    /// view, which repaints itself. `None` when the document or pane is gone.
    pub fn update_pane<R>(
        &mut self,
        id: DocumentId,
        pane: PaneId,
        edit: impl FnOnce(&mut PaneState) -> R,
    ) -> Option<R> {
        let state = self
            .server
            .workspace_mut()
            .document_mut(id)?
            .pane_mut(pane)?;
        Some(edit(state))
    }

    /// Runs `edit` on a document without announcing it, for view-side
    /// configuration that does not change text (attaching a pane, the height
    /// estimator).
    pub fn configure_document<R>(
        &mut self,
        id: DocumentId,
        edit: impl FnOnce(&mut DocumentSession) -> R,
    ) -> Option<R> {
        Some(edit(self.server.workspace_mut().document_mut(id)?))
    }
}

#[cfg(test)]
mod tests {
    use gpui::{AppContext as _, TestAppContext};
    use pica_buffer::{BufferOffset, TextEdit, Timestamp, Transaction};
    use pica_workspace::WorkspaceConfig;

    use super::*;

    fn enable_checks(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::SettingsManager::ensure(cx).update(cx, |manager, cx| {
                let mut settings = manager.settings().clone();
                settings.plugins.set_enabled("markdown_checks", true);
                manager.save(settings, cx).expect("enable checks");
            });
        });
    }

    #[gpui::test]
    fn diagnostics_publish_only_the_latest_revision(cx: &mut TestAppContext) {
        enable_checks(cx);
        let temp = tempfile::tempdir().expect("workspace");
        let source = "```rust\nlet invalid =\n";
        std::fs::write(temp.path().join("note.md"), source).expect("document");
        let mut workspace =
            WorkspaceSession::open(temp.path(), WorkspaceConfig::default()).expect("workspace");
        let path = workspace.resolve("note.md").expect("path");
        let doc = workspace.open_document(&path).expect("document");
        let model = cx.new(|_| WorkspaceModel::new(workspace));

        model.update(cx, |model, cx| {
            assert!(model.diagnostics(doc, cx).is_none());
            let original = model.analysis_pending.get(&doc).expect("pending check");
            let in_flight = original.cancel.clone();
            let mut len = source.len();
            for text in ["Middle revision\n", "Clean final revision\n"] {
                let transaction = Transaction::new(vec![TextEdit::replace(
                    BufferOffset::ZERO..BufferOffset::new(len),
                    text,
                )]);
                model
                    .update_document(doc, cx, |document| {
                        document.commit(None, &transaction, None, Timestamp::from_millis(0))
                    })
                    .expect("open document")
                    .expect("replace text");
                len = text.len();
                assert!(model.diagnostics(doc, cx).is_none());
                assert!(in_flight.is_cancelled());
                assert!(
                    model
                        .analysis_pending
                        .get(&doc)
                        .expect("same worker")
                        .cancel
                        .same_operation(&in_flight)
                );
            }
        });
        cx.run_until_parked();
        model.update(cx, |model, cx| {
            assert!(model.analysis_pending.is_empty());
            let (revision, _) = model
                .analysis
                .get(&doc)
                .expect("checked the latest revision");
            assert_eq!(*revision, model.document(doc).expect("document").revision());
            assert!(model.diagnostics(doc, cx).expect("ready").is_empty());
        });
    }

    #[gpui::test]
    fn undo_rechecks_a_revision_whose_pending_job_was_superseded(cx: &mut TestAppContext) {
        enable_checks(cx);
        let temp = tempfile::tempdir().expect("workspace");
        std::fs::write(temp.path().join("note.md"), "[missing](missing.png)\n").expect("document");
        let mut workspace =
            WorkspaceSession::open(temp.path(), WorkspaceConfig::default()).expect("workspace");
        let path = workspace.resolve("note.md").expect("path");
        let doc = workspace.open_document(&path).expect("document");
        let model = cx.new(|_| WorkspaceModel::new(workspace));

        model.update(cx, |model, cx| {
            assert!(model.diagnostics(doc, cx).is_none());
            let revision = model.document(doc).expect("document").revision();
            let transaction = Transaction::new(vec![TextEdit::insert(BufferOffset::ZERO, "a")]);
            model
                .update_document(doc, cx, |document| {
                    document.commit(None, &transaction, None, Timestamp::from_millis(0))
                })
                .expect("open document")
                .expect("edit");
            assert!(model.diagnostics(doc, cx).is_none());
            model
                .update_document(doc, cx, |document| document.undo(None))
                .expect("open document")
                .expect("undo");
            assert_eq!(model.document(doc).expect("document").revision(), revision);
        });
        cx.run_until_parked();
        model.update(cx, |model, cx| {
            let diagnostics = model.diagnostics(doc, cx).expect("rechecked revision");
            assert_eq!(
                diagnostics.as_slice()[0].code,
                pica_markdown::DiagnosticCode::Vmd203
            );
        });
    }

    #[gpui::test]
    fn closing_documents_releases_cached_and_pending_diagnostics(cx: &mut TestAppContext) {
        enable_checks(cx);
        let temp = tempfile::tempdir().expect("workspace");
        for name in ["ready.md", "pending.md"] {
            std::fs::write(temp.path().join(name), "[image](missing.png)\n").expect("document");
        }
        let mut workspace =
            WorkspaceSession::open(temp.path(), WorkspaceConfig::default()).expect("workspace");
        let [ready, pending] = ["ready.md", "pending.md"].map(|name| {
            let path = workspace.resolve(name).expect("path");
            workspace.open_document(&path).expect("document")
        });
        let model = cx.new(|_| {
            WorkspaceModel::with_server(McpServer::new(workspace, ServerConfig::default()))
        });
        model.update(cx, |model, cx| {
            assert!(model.diagnostics(ready, cx).is_none());
        });
        cx.run_until_parked();
        model.update(cx, |model, cx| {
            let result = model.diagnostics(ready, cx).expect("completed diagnostics");
            assert_eq!(
                result.as_slice()[0].code,
                pica_markdown::DiagnosticCode::Vmd203
            );
            assert!(model.diagnostics(pending, cx).is_none());
            assert!(model.analysis_pending.contains_key(&pending));
            model.close_document(ready);
            model.close_document(pending);
            assert!(model.analysis.is_empty());
            assert!(model.analysis_pending.is_empty());
        });
        cx.run_until_parked();
        model.read_with(cx, |model, _| assert!(model.analysis.is_empty()));
    }
}
