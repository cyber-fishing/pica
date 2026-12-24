use std::collections::HashSet;
use std::time::Duration;

use pica_buffer::Revision;
use pica_editor::DocumentSession;
use pica_markdown::Diagnostic;
use pica_workbench::PanelGate;
use pica_workspace::{
    DocumentId, ScanCancel, WorkspaceDiagnosticReport, WorkspaceDiagnosticsCancel, WorkspaceSession,
};
use rune::{Latest, Waker};

use super::RESCAN_DEBOUNCE;
use super::types::{
    ASYNC_ACTIVE_DIAG_THRESHOLD, ActiveDocDiagOutcome, DisplayRow, ProblemCounts, ProblemFilter,
    ProblemRow, ScanOutcome, WorkspaceFixNotice, WorkspaceProblemKey,
};

/// Main-pane Workspace Problems state and background diagnostic scan coordinator.
pub(crate) struct ProblemsState {
    pub(super) enabled: bool,
    pub(super) gate: PanelGate,
    pub(super) active_doc: Option<DocumentId>,
    pub(super) active_revision: Option<Revision>,
    pub(super) active_rows: Vec<ProblemRow>,
    pub(super) workspace: Option<WorkspaceDiagnosticReport>,
    pub(super) counts: ProblemCounts,
    pub(super) filter: ProblemFilter,
    pub(super) expanded: HashSet<WorkspaceProblemKey>,
    pub(super) last_fix: Option<WorkspaceFixNotice>,
    pub(super) error: Option<String>,
    pub(super) scan_generation: u64,
    pub(super) report_generation: u64,
    pub(super) rows_version: u64,
    pub(super) scan_cancel: Option<WorkspaceDiagnosticsCancel>,
    pub(super) debounced_scan: Latest<ScanOutcome>,
    pub(super) immediate_scan: Latest<ScanOutcome>,
    pub(super) active_scan_generation: u64,
    pub(super) active_scan_cancel: Option<ScanCancel>,
    pub(super) active_scan: Latest<Option<ActiveDocDiagOutcome>>,
    pub(super) has_waker: bool,
    pub(super) display_rows: Vec<DisplayRow>,
}

impl Default for ProblemsState {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for ProblemsState {
    fn drop(&mut self) {
        self.invalidate_scan();
        self.cancel_active_doc_scan();
    }
}

impl ProblemsState {
    /// Creates a hidden Problems state with `markdown_checks` enabled by default.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::with_debounce(RESCAN_DEBOUNCE)
    }

    /// Creates a Problems state with an explicit debounce duration (for deterministic tests).
    #[must_use]
    pub(crate) fn with_debounce(debounce: Duration) -> Self {
        Self {
            enabled: true,
            gate: PanelGate::with_visible(false),
            active_doc: None,
            active_revision: None,
            active_rows: Vec::new(),
            workspace: None,
            counts: ProblemCounts::default(),
            filter: ProblemFilter::All,
            expanded: HashSet::new(),
            last_fix: None,
            error: None,
            scan_generation: 0,
            report_generation: 0,
            rows_version: 0,
            scan_cancel: None,
            debounced_scan: Latest::default().debounce(debounce),
            immediate_scan: Latest::default(),
            active_scan_generation: 0,
            active_scan_cancel: None,
            active_scan: Latest::default().debounce(Duration::from_millis(200)),
            has_waker: false,
            display_rows: Vec::new(),
        }
    }

    /// Attaches the Rune runtime waker so finished scans wake `poll`.
    pub(crate) fn install_waker(&mut self, waker: Waker) {
        self.has_waker = true;
        self.debounced_scan.set_waker(waker.clone());
        self.immediate_scan.set_waker(waker.clone());
        self.active_scan.set_waker(waker);
    }

    /// Updates plugin activation; disabling immediately cancels scans and clears caches.
    pub(crate) fn set_enabled(&mut self, enabled: bool) {
        if self.enabled != enabled {
            self.enabled = enabled;
            if !enabled {
                self.stop_checks();
            }
        }
    }

    /// Tears down active scans and cached reports when `markdown_checks` is disabled.
    pub(crate) fn stop_checks(&mut self) {
        self.invalidate_scan();
        self.cancel_active_doc_scan();
        self.active_rows.clear();
        self.active_revision = None;
        self.workspace = None;
        self.expanded.clear();
        self.last_fix = None;
        self.error = None;
        self.counts = ProblemCounts::default();
        self.rebuild_display_rows();
    }

    /// Whether all debounced/in-flight diagnostic scans have completed and drained.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn is_settled(&self) -> bool {
        !self.is_any_scan_pending()
            && self.active_scan_cancel.is_none()
            && self.scan_cancel.is_none()
    }

    /// Number of times active-document diagnostics were recomputed via [`PanelGate`].
    #[cfg(test)]
    #[must_use]
    pub(crate) fn rebuilds(&self) -> usize {
        self.gate.runs()
    }

    /// Shows or hides the Problems page. Opening catches up active rows and starts
    /// an immediate workspace scan; hiding cancels any active scan.
    pub(crate) fn set_visible(&mut self, visible: bool, workspace: &WorkspaceSession) {
        let was_visible = self.gate.is_visible();
        if self.gate.set_visible(visible).is_some() {
            self.recompute_active(workspace);
        }
        if visible && !was_visible {
            if self.enabled {
                self.scan_workspace(workspace);
            }
        } else if was_visible && !visible {
            self.cancel_workspace_scan();
        }
    }

    /// Currently tracked active document for inline squiggles and QuickFix popovers.
    #[must_use]
    pub(crate) fn active_document(&self) -> Option<DocumentId> {
        self.active_doc
    }

    /// Updates the focused document tracked for active QuickFixes and hidden badge counts.
    pub(crate) fn set_active_document(
        &mut self,
        doc: Option<DocumentId>,
        workspace: &WorkspaceSession,
    ) {
        if self.active_doc == doc {
            return;
        }
        self.active_doc = doc;
        self.active_rows = Vec::new();
        self.active_revision = None;
        self.error = None;
        self.notify_document_changed(doc, workspace);
    }

    /// Notifies the Problems page of a document change: refreshes inline active-document
    /// diagnostics immediately for editor squiggles, gates full Problems page rebuilds
    /// through [`PanelGate`], and schedules a debounced workspace rescan while visible.
    pub(crate) fn notify_document_changed(
        &mut self,
        changed: Option<DocumentId>,
        workspace: &WorkspaceSession,
    ) {
        if !self.enabled {
            return;
        }
        if changed == self.active_doc || changed.is_none() {
            let rev = self
                .active_doc
                .and_then(|id| workspace.document(id))
                .map(DocumentSession::revision);
            if self.gate.admit(self.active_doc, rev) {
                self.recompute_active(workspace);
            } else {
                self.recompute_active_rows(workspace);
            }
        }
        if self.gate.is_visible() {
            self.schedule_workspace_scan(workspace);
        }
    }

    /// Recomputes active-document diagnostic rows when its revision changed and records
    /// a Problems page rebuild in [`PanelGate`].
    pub(crate) fn recompute_active(&mut self, workspace: &WorkspaceSession) {
        self.gate.ran();
        self.recompute_active_rows(workspace);
    }

    /// Refreshes inline active-document diagnostics for the focused editor without
    /// advancing the hidden Problems page's [`PanelGate`] counter.
    pub(crate) fn recompute_active_rows(&mut self, workspace: &WorkspaceSession) {
        let Some((id, document)) = self
            .active_doc
            .filter(|_| self.enabled)
            .and_then(|id| workspace.document(id).map(|doc| (id, doc)))
        else {
            self.cancel_active_doc_scan();
            self.active_rows = Vec::new();
            self.active_revision = None;
            return;
        };
        crate::perf_monitor::whitebox::inc_diagnostics_run();
        let revision = document.revision();
        let async_live = self.has_waker && !(cfg!(test) || rune::is_headless());
        // A pasted log or long paragraph can be a single, expensive block.
        let small = document.syntax().top_level_count() <= ASYNC_ACTIVE_DIAG_THRESHOLD
            && document.text().len() <= 128 * 1024;
        if async_live || !small {
            // Fast/slow tier split (#595 §1.1): never run LaTeX, Mermaid, or
            // filesystem probing on the live UI thread. On small docs, run the
            // microsecond block-cached fast tier synchronously and schedule ONLY
            // the slow tier asynchronously with debounce; on large docs, run both
            // tiers off the UI thread.
            if small {
                let mut diagnostics: Vec<Diagnostic> =
                    workspace.diagnostics(document).into_iter().collect();
                if self.active_revision == Some(revision) {
                    diagnostics.extend(
                        self.active_rows
                            .drain(..)
                            .map(|row| row.diagnostic)
                            .filter(|d| d.code.is_slow()),
                    );
                }
                diagnostics.sort_by(|a, b| {
                    (a.severity, a.code, a.span.start, a.span.end).cmp(&(
                        b.severity,
                        b.code,
                        b.span.start,
                        b.span.end,
                    ))
                });
                self.active_rows = diagnostics
                    .into_iter()
                    .map(|diagnostic| ProblemRow {
                        diagnostic,
                        revision,
                    })
                    .collect();
                self.active_revision = Some(revision);
                self.error = None;
                self.schedule_active_doc_scan(id, workspace, true);
                return;
            } else if self.active_revision != Some(revision) {
                self.active_rows.clear();
                self.active_revision = None;
            }
            self.error = None;
            self.schedule_active_doc_scan(id, workspace, false);
            return;
        }
        self.cancel_active_doc_scan();
        let mut diagnostics: Vec<_> = workspace
            .diagnostics_with_resources(id)
            .into_iter()
            .collect();
        diagnostics.sort_by(|a, b| {
            (a.severity, a.code, a.span.start, a.span.end).cmp(&(
                b.severity,
                b.code,
                b.span.start,
                b.span.end,
            ))
        });
        if self.active_revision == Some(revision)
            && self
                .active_rows
                .iter()
                .map(|r| &r.diagnostic)
                .eq(diagnostics.iter())
        {
            return;
        }
        self.active_rows = diagnostics
            .into_iter()
            .map(|diagnostic| ProblemRow {
                diagnostic,
                revision,
            })
            .collect();
        self.active_revision = Some(revision);
        self.error = None;
    }

    /// Current active-document rows, sorted by severity/code/span.
    #[must_use]
    pub(crate) fn active_rows(&self) -> &[ProblemRow] {
        &self.active_rows
    }

    /// Document identity that owns [`Self::active_rows`].
    #[must_use]
    pub(crate) fn active_doc_id(&self) -> Option<DocumentId> {
        self.active_doc
    }

    /// Cached latest workspace diagnostic report.
    #[must_use]
    pub(crate) fn workspace_report(&self) -> Option<&WorkspaceDiagnosticReport> {
        self.workspace.as_ref()
    }

    /// Cached diagnostic totals across the workspace report.
    #[must_use]
    pub(crate) fn counts(&self) -> ProblemCounts {
        self.counts
    }

    /// Status-bar badge count (`0` when `markdown_checks` is disabled).
    #[must_use]
    pub(crate) fn badge_count(&self) -> usize {
        if !self.enabled {
            0
        } else if self.workspace.is_some() {
            self.counts.total
        } else {
            self.active_rows.len()
        }
    }

    /// Active workspace filter.
    #[must_use]
    pub(crate) fn filter(&self) -> ProblemFilter {
        self.filter
    }

    /// Changes the active display filter without re-running the workspace scan.
    pub(crate) fn set_filter(&mut self, filter: ProblemFilter) {
        if self.filter != filter {
            self.filter = filter;
            self.rebuild_display_rows();
        }
    }

    /// Persistent result of the last explicit workspace fix operation.
    #[must_use]
    pub(crate) fn last_fix_notice(&self) -> Option<&WorkspaceFixNotice> {
        self.last_fix.as_ref()
    }

    /// Clears the persistent last-fix notice banner.
    pub(crate) fn dismiss_fix_notice(&mut self) {
        self.last_fix = None;
    }

    /// Whether a debounced or active background workspace scan is pending.
    #[must_use]
    pub(crate) fn is_scanning(&self) -> bool {
        self.debounced_scan.is_pending()
            || self.immediate_scan.is_pending()
            || self.scan_cancel.as_ref().is_some_and(|c| !c.is_cancelled())
    }

    /// Returns `true` when either a workspace scan or the debounced active-document
    /// diagnostic scan is still pending (used by test settling harnesses).
    #[cfg(test)]
    pub(crate) fn is_any_scan_pending(&self) -> bool {
        self.is_scanning() || self.active_scan.is_pending()
    }

    /// Number of flattened virtual rows currently projected for [`El::virtual_rows`].
    #[cfg(test)]
    #[must_use]
    pub(crate) fn display_row_count(&self) -> usize {
        self.display_rows.len()
    }

    /// Expands or collapses full details for one workspace diagnostic.
    pub(crate) fn toggle_workspace_row(&mut self, file_index: usize, diagnostic_index: usize) {
        let Some(key) = self
            .workspace
            .as_ref()
            .and_then(|r| r.files.get(file_index))
            .and_then(|f| {
                f.diagnostics
                    .as_slice()
                    .get(diagnostic_index)
                    .map(|d| WorkspaceProblemKey::of(&f.path, d))
            })
        else {
            return;
        };
        if !self.expanded.remove(&key) {
            self.expanded.insert(key);
        }
        self.rebuild_display_rows();
    }

    /// Starts an immediate background workspace scan, cancelling any previous generation.
    pub(crate) fn scan_workspace(&mut self, workspace: &WorkspaceSession) {
        self.start_scan(workspace, false);
    }

    /// Schedules a 250 ms debounced background workspace scan via [`rune::Latest`].
    pub(crate) fn schedule_workspace_scan(&mut self, workspace: &WorkspaceSession) {
        self.start_scan(workspace, true);
    }

    pub(super) fn start_scan(&mut self, workspace: &WorkspaceSession, debounced: bool) {
        if !self.enabled {
            return;
        }
        self.invalidate_scan();
        let generation = self.scan_generation;
        let snapshot = workspace.diagnostics_snapshot();
        let cancel = WorkspaceDiagnosticsCancel::new();
        self.scan_cancel = Some(cancel.clone());
        let slot = if debounced {
            &self.debounced_scan
        } else {
            &self.immediate_scan
        };
        slot.request(
            (generation, snapshot, cancel),
            |(generation, snapshot, cancel)| ScanOutcome {
                generation,
                report: snapshot.scan(&cancel),
            },
        );
    }

    /// Runs a synchronous workspace scan immediately (useful for deterministic tests).
    #[cfg(test)]
    pub(crate) fn scan_workspace_sync(&mut self, workspace: &WorkspaceSession) {
        if !self.enabled {
            return;
        }
        self.invalidate_scan();
        let report = workspace
            .diagnostics_snapshot()
            .scan(&WorkspaceDiagnosticsCancel::new());
        self.apply_workspace_report(report);
    }

    pub(super) fn cancel_active_doc_scan(&mut self) {
        self.active_scan_generation = self.active_scan_generation.wrapping_add(1);
        if let Some(cancel) = self.active_scan_cancel.take() {
            cancel.cancel();
        }
        self.active_scan.cancel();
    }

    pub(super) fn schedule_active_doc_scan(
        &mut self,
        id: DocumentId,
        workspace: &WorkspaceSession,
        slow_only: bool,
    ) {
        self.cancel_active_doc_scan();
        let Some(snapshot) = workspace.analysis_snapshot(id) else {
            return;
        };
        let lint = workspace.lint_config().clone();
        let cancel = ScanCancel::new();
        let generation = self.active_scan_generation;
        self.active_scan_cancel = Some(cancel.clone());
        self.active_scan.request(
            (generation, id, snapshot, lint, cancel, slow_only),
            |(generation, document, snapshot, lint, cancel, slow_only)| {
                let res = if slow_only {
                    snapshot.check_slow_cancellable(&cancel)?
                } else {
                    snapshot.check_cancellable(&lint, &cancel)?
                };
                let mut diagnostics: Vec<_> = res.diagnostics.into_iter().collect();
                diagnostics.sort_by(|a, b| {
                    (a.severity, a.code, a.span.start, a.span.end).cmp(&(
                        b.severity,
                        b.code,
                        b.span.start,
                        b.span.end,
                    ))
                });
                Some(ActiveDocDiagOutcome {
                    generation,
                    document,
                    revision: res.revision,
                    slow_only,
                    diagnostics,
                })
            },
        );
    }

    /// Cancels any running or debounced workspace scan and discards its result.
    pub(crate) fn cancel_workspace_scan(&mut self) {
        self.invalidate_scan();
    }

    fn poll_active(&mut self, workspace: &WorkspaceSession) -> bool {
        let Some(completed) = self.active_scan.take() else {
            return false;
        };
        self.active_scan_cancel = None;
        let Some(outcome) = completed else {
            return false;
        };
        if outcome.generation != self.active_scan_generation
            || !self.enabled
            || self.active_doc != Some(outcome.document)
        {
            return false;
        }
        if workspace
            .document(outcome.document)
            .is_none_or(|doc| doc.revision() != outcome.revision)
        {
            self.recompute_active_rows(workspace);
            return true;
        }
        let mut merged = outcome.diagnostics;
        if outcome.slow_only && self.active_revision == Some(outcome.revision) {
            merged.extend(
                self.active_rows
                    .iter()
                    .map(|r| r.diagnostic.clone())
                    .filter(|d| !d.code.is_slow()),
            );
            merged.sort_by(|a, b| {
                (a.severity, a.code, a.span.start, a.span.end).cmp(&(
                    b.severity,
                    b.code,
                    b.span.start,
                    b.span.end,
                ))
            });
        }
        if self.active_revision == Some(outcome.revision)
            && self
                .active_rows
                .iter()
                .map(|r| &r.diagnostic)
                .eq(merged.iter())
        {
            return false;
        }
        self.active_rows = merged
            .into_iter()
            .map(|diagnostic| ProblemRow {
                diagnostic,
                revision: outcome.revision,
            })
            .collect();
        self.active_revision = Some(outcome.revision);
        self.error = None;
        true
    }

    /// Polls finished background scans on the UI thread, guarding open-document revisions.
    /// Stale open-document revisions discard the report and reschedule a debounced scan.
    pub(crate) fn poll(&mut self, workspace: &WorkspaceSession) -> bool {
        let mut changed = self.poll_active(workspace);
        for outcome in [self.immediate_scan.take(), self.debounced_scan.take()]
            .into_iter()
            .flatten()
        {
            if outcome.generation != self.scan_generation {
                continue;
            }
            self.scan_cancel = None;
            changed = true;
            if outcome.report.cancelled || !self.enabled {
                continue;
            }
            let stale = outcome.report.files.iter().any(|file| {
                file.document.is_some_and(|id| {
                    workspace
                        .document(id)
                        .is_none_or(|doc| doc.revision() != file.revision)
                })
            });
            if stale {
                self.schedule_workspace_scan(workspace);
                continue;
            }
            self.apply_workspace_report(outcome.report);
        }
        changed
    }
}
