//! Workspace-wide structured diagnostics, navigation and guarded QuickFixes.
//!
//! The full scan runs against an immutable workspace snapshot off the UI
//! thread. The small active-document API remains for editor/status integration
//! and regression tests; the main page renders the workspace report.

use std::collections::HashSet;
use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use gpui::prelude::FluentBuilder;
use gpui::{
    Context, Entity, EventEmitter, FocusHandle, InteractiveElement, IntoElement, ParentElement,
    Render, ScrollHandle, SharedString, StatefulInteractiveElement, Styled, Subscription, Task,
    Window, div, px,
};
use pica_buffer::{BufferOffset, Revision, Timestamp, Transaction};
use pica_editor::{DocumentSession, SessionError};
use pica_markdown::{
    Diagnostic, DiagnosticCode, DiagnosticSeverity, LintConfig, LintFixError,
    diagnostics_with_lints, preferred_lint_edits,
};
use pica_workspace::{
    DocumentId, ScanCancel, WorkspaceDiagnosticFile, WorkspaceDiagnosticReport,
    WorkspaceDiagnosticsCancel, WorkspaceFixError, WorkspaceFixFileResult, WorkspaceFixOutcome,
    WorkspaceFixReport, WorkspacePath,
};

use crate::components::{BadgeTone, Button, CountBadge, EmptyState, Icon, ListRow, icon_button};
use crate::model::{ModelEvent, WorkspaceModel};
use crate::sidebar::visibility::PanelGate;
use crate::task_center::{Completion, Progress, Scope, TaskHandle, TaskKind, scan::ScanTask};
use crate::theme::Theme;

const RESCAN_DEBOUNCE: Duration = Duration::from_millis(250);

/// One active-document diagnostic and the revision from which it was computed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProblemRow {
    /// The structured diagnostic; the panel never reparses display text.
    pub diagnostic: Diagnostic,
    /// The document revision that produced `diagnostic`.
    pub revision: Revision,
}

/// What the Problems page asks the workbench to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProblemsEvent {
    /// Select and reveal this exact range in the active editor, when one exists.
    Reveal(Range<BufferOffset>),
    /// Open the diagnostic's workspace file and reveal its exact source range.
    RevealIn {
        /// The file containing the diagnostic.
        path: WorkspacePath,
        /// Exact buffer coordinates from the same document snapshot.
        range: Range<BufferOffset>,
    },
}

/// Why a QuickFix was not applied.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum QuickFixError {
    /// There is no focused document.
    #[error("no document is focused")]
    NoDocument,
    /// The list was computed from an older document revision.
    #[error("the diagnostic is stale (revision {expected:?}, current {current:?})")]
    Stale {
        /// The revision held by the visible row.
        expected: Revision,
        /// The revision in the document now.
        current: Revision,
    },
    /// The current CST no longer has this diagnostic/action.
    #[error("the diagnostic or QuickFix is no longer available")]
    ActionUnavailable,
    /// The lint fixes cannot form one non-overlapping transaction.
    #[error(transparent)]
    Lint(#[from] LintFixError),
    /// The document session rejected the transaction.
    #[error(transparent)]
    Session(#[from] SessionError),
}

/// Which workspace diagnostics the page displays.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProblemFilter {
    /// Every diagnostic.
    #[default]
    All,
    /// Only errors.
    Errors,
    /// Diagnostics with at least one structured CodeAction.
    Fixable,
}

impl ProblemFilter {
    fn admits(self, diagnostic: &Diagnostic) -> bool {
        match self {
            Self::All => true,
            Self::Errors => diagnostic.severity == DiagnosticSeverity::Error,
            Self::Fixable => !diagnostic.fixes.is_empty(),
        }
    }
}

/// Persistent result of the last explicit workspace fix operation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkspaceFixNotice {
    /// Successfully changed files.
    pub changed: usize,
    /// Files rejected by freshness, action, transaction or save gates.
    pub failed: usize,
    /// Per-file errors; no content is copied into this notice.
    pub failures: Vec<(WorkspacePath, String)>,
}

impl WorkspaceFixNotice {
    fn from_report(report: &WorkspaceFixReport) -> Self {
        Self {
            changed: report.changed_files(),
            failed: report.failed_files(),
            failures: report
                .files
                .iter()
                .filter_map(|file| {
                    file.result
                        .as_ref()
                        .err()
                        .map(|error| (file.path.clone(), error.to_string()))
                })
                .collect(),
        }
    }

    fn one(path: &WorkspacePath, result: &Result<WorkspaceFixOutcome, WorkspaceFixError>) -> Self {
        match result {
            Ok(_) => Self {
                changed: 1,
                failed: 0,
                failures: Vec::new(),
            },
            Err(error) => Self {
                changed: 0,
                failed: 1,
                failures: vec![(path.clone(), error.to_string())],
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ProblemKey {
    code: DiagnosticCode,
    start: BufferOffset,
    end: BufferOffset,
}

impl ProblemKey {
    fn of(diagnostic: &Diagnostic) -> Self {
        Self {
            code: diagnostic.code,
            start: diagnostic.span.start,
            end: diagnostic.span.end,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct WorkspaceProblemKey {
    path: WorkspacePath,
    problem: ProblemKey,
}

impl WorkspaceProblemKey {
    fn of(path: &WorkspacePath, diagnostic: &Diagnostic) -> Self {
        Self {
            path: path.clone(),
            problem: ProblemKey::of(diagnostic),
        }
    }
}

struct PreparedFix {
    transaction: Transaction,
    revision: Revision,
    target: BufferOffset,
}

/// Resolves a visible active-document row against the current CST. Edits are
/// always taken from the fresh diagnostic, never copied from a stale row.
fn prepare_quickfix(
    document: &DocumentSession,
    config: &LintConfig,
    row: &ProblemRow,
    action_index: usize,
) -> Result<PreparedFix, QuickFixError> {
    let current = document.revision();
    if current != row.revision {
        return Err(QuickFixError::Stale {
            expected: row.revision,
            current,
        });
    }
    let Some(requested_action) = row.diagnostic.fixes.get(action_index) else {
        return Err(QuickFixError::ActionUnavailable);
    };
    let current_diagnostics = diagnostics_with_lints(document.syntax(), document.text(), config);
    let Some(current_diagnostic) = current_diagnostics
        .iter()
        .find(|candidate| **candidate == row.diagnostic)
    else {
        return Err(QuickFixError::ActionUnavailable);
    };
    let Some(action) = current_diagnostic
        .fixes
        .iter()
        .find(|action| action.kind == requested_action.kind)
    else {
        return Err(QuickFixError::ActionUnavailable);
    };
    Ok(PreparedFix {
        transaction: Transaction::new(action.edits.clone()),
        revision: current,
        target: current_diagnostic.span.start,
    })
}

struct PreparedLintFixes {
    transaction: Transaction,
    revision: Revision,
}

/// Recomputes all preferred lint fixes at the active document revision.
fn prepare_lint_fixes(
    document: &DocumentSession,
    config: &LintConfig,
    expected: Revision,
) -> Result<PreparedLintFixes, QuickFixError> {
    let current = document.revision();
    if current != expected {
        return Err(QuickFixError::Stale { expected, current });
    }
    let set = diagnostics_with_lints(document.syntax(), document.text(), config);
    let edits = preferred_lint_edits(&set)?;
    if edits.is_empty() {
        return Err(QuickFixError::ActionUnavailable);
    }
    Ok(PreparedLintFixes {
        transaction: Transaction::new(edits),
        revision: current,
    })
}

/// The workspace Problems page and active-document diagnostic cache.
pub struct ProblemsPanel {
    model: Entity<WorkspaceModel>,
    doc: Option<DocumentId>,
    revision: Option<Revision>,
    rows: Vec<ProblemRow>,
    expanded: HashSet<ProblemKey>,
    error: Option<SharedString>,
    gate: PanelGate,
    hidden_count: Option<usize>,
    page_focus: FocusHandle,
    workspace: Option<WorkspaceDiagnosticReport>,
    workspace_expanded: HashSet<WorkspaceProblemKey>,
    filter: ProblemFilter,
    scan_generation: u64,
    scan_cancel: Option<WorkspaceDiagnosticsCancel>,
    rescan: Option<Task<()>>,
    workspace_scroll: ScrollHandle,
    last_fix: Option<WorkspaceFixNotice>,
    fix_cancel: Option<ScanCancel>,
    _model_events: Subscription,
}

impl EventEmitter<ProblemsEvent> for ProblemsPanel {}

pub(crate) const PLUGIN: crate::official_plugins::OfficialPlugin =
    crate::official_plugins::OfficialPlugin {
        id: "markdown_checks",
        title_key: "settings.plugin_markdown_checks",
        description_key: "settings.plugin_markdown_checks_description",
        category: crate::official_plugins::PluginCategory::Writing,
        use_hint_key: "settings.plugin_markdown_checks_use",
        contributions: &[
            crate::official_plugins::Contribution::Panel(super::SidebarPanel::Problems),
            crate::official_plugins::Contribution::WorkbenchActivation(
                |view, enabled, window, cx| view.set_markdown_checks(enabled, window, cx),
            ),
        ],
    };

impl ProblemsPanel {
    pub(crate) fn stop_checks(&mut self, cx: &mut Context<Self>) {
        self.invalidate_scan();
        if let Some(cancel) = self.fix_cancel.take() {
            cancel.cancel();
        }
        self.rows.clear();
        self.expanded.clear();
        self.revision = None;
        self.error = None;
        self.hidden_count = None;
        self.workspace = None;
        self.workspace_expanded.clear();
        self.last_fix = None;
        cx.notify();
    }

    /// Creates the page. The workbench starts the first workspace scan when
    /// a pane shows it.
    pub fn new(model: Entity<WorkspaceModel>, cx: &mut Context<Self>) -> Self {
        let events = cx.subscribe(&model, |this, _, event: &ModelEvent, cx| {
            let (ModelEvent::DocumentChanged(id) | ModelEvent::DiagnosticsChanged(id)) = event
            else {
                return;
            };
            if this.doc == Some(*id) {
                this.document_changed(cx);
            }
            if matches!(event, ModelEvent::DocumentChanged(_)) {
                this.schedule_workspace_scan(cx);
            }
        });
        Self {
            model,
            doc: None,
            revision: None,
            rows: Vec::new(),
            expanded: HashSet::new(),
            error: None,
            gate: PanelGate::new(),
            hidden_count: None,
            page_focus: cx.focus_handle().tab_index(0).tab_stop(true),
            workspace: None,
            workspace_expanded: HashSet::new(),
            filter: ProblemFilter::All,
            scan_generation: 0,
            scan_cancel: None,
            rescan: None,
            workspace_scroll: ScrollHandle::new(),
            last_fix: None,
            fix_cancel: None,
            _model_events: events,
        }
    }

    /// Shows cached active-document diagnostics for `doc`.
    pub fn set_document(&mut self, doc: Option<DocumentId>, cx: &mut Context<Self>) {
        if self.doc == doc {
            return;
        }
        self.doc = doc;
        self.revision = None;
        self.expanded.clear();
        self.error = None;
        self.document_changed(cx);
    }

    /// The active document retained while the Problems page itself has focus.
    #[must_use]
    pub fn document(&self) -> Option<DocumentId> {
        self.doc
    }

    /// Tells the page whether it is on screen. Opening it refreshes active rows
    /// and starts a fresh whole-workspace scan.
    pub fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        let was_visible = self.gate.is_visible();
        if self.gate.set_visible(visible).is_some() {
            self.recompute(cx);
        }
        if visible && !was_visible {
            self.scan_workspace(cx);
        } else if was_visible && !visible {
            self.cancel_workspace_scan(cx);
        }
    }

    /// Focuses the page rather than leaving focus in a hidden editor/sidebar.
    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.page_focus, cx);
    }

    /// Focus handle for keyboard navigation after leaving another panel.
    #[must_use]
    pub fn focus_handle(&self) -> FocusHandle {
        self.page_focus.clone()
    }

    /// How many times the active-document rows were rebuilt.
    #[must_use]
    pub fn rebuilds(&self) -> usize {
        self.gate.runs()
    }

    /// Workspace count while the Problems page is visible, or the active
    /// document's diagnostics while it is closed.
    pub fn badge_count(&mut self, cx: &mut Context<Self>) -> usize {
        if !PLUGIN.enabled(cx) {
            return 0;
        }
        if self.gate.is_visible()
            && let Some(report) = &self.workspace
        {
            if !self.is_scanning() {
                return report.problem_count();
            }
            // While a rescan is debounced/running, do not show the previous
            // revision's active-document count. Other files keep their latest
            // completed report while this document's result is pending.
            let Some(doc) = self.doc else {
                return report.problem_count();
            };
            let model = self.model.clone();
            let path = model.read(cx).session().document_path(doc).cloned();
            let other = report
                .files
                .iter()
                .filter(|file| {
                    file.document != Some(doc)
                        && path.as_ref().is_none_or(|path| file.path != *path)
                })
                .map(|file| file.diagnostics.len())
                .sum::<usize>();
            let current = model
                .update(cx, |model, cx| model.diagnostics(doc, cx))
                .map_or(0, |set| set.len());
            return other + current;
        }
        if self.gate.is_visible() {
            return self.rows.len();
        }
        if let Some(count) = self.hidden_count {
            return count;
        }
        let doc = self.doc;
        let count = doc
            .and_then(|doc| {
                self.model
                    .update(cx, |model, cx| model.diagnostics(doc, cx))
            })
            .map_or(0, |set| set.len());
        self.hidden_count = Some(count);
        count
    }

    pub(crate) fn workspace_badge_count(&self) -> Option<usize> {
        self.workspace
            .as_ref()
            .map(WorkspaceDiagnosticReport::problem_count)
    }

    fn document_changed(&mut self, cx: &mut Context<Self>) {
        let revision = self
            .doc
            .and_then(|doc| self.model.read(cx).document(doc))
            .map(|document| document.revision());
        if self.gate.admit(self.doc, revision) {
            self.recompute(cx);
        } else {
            self.hidden_count = None;
        }
    }

    /// The current active-document rows, ordered by severity/code/range.
    #[must_use]
    pub fn rows(&self) -> &[ProblemRow] {
        &self.rows
    }

    /// The revision represented by the active-document rows.
    #[must_use]
    pub fn revision(&self) -> Option<Revision> {
        self.revision
    }

    /// The latest complete or partially skipped workspace scan.
    #[must_use]
    pub fn workspace_report(&self) -> Option<&WorkspaceDiagnosticReport> {
        self.workspace.as_ref()
    }

    /// Whether a background scan or debounced rescan is pending.
    #[must_use]
    pub fn is_scanning(&self) -> bool {
        self.rescan.is_some()
            || self
                .scan_cancel
                .as_ref()
                .is_some_and(|cancel| !cancel.is_cancelled())
    }

    /// The active workspace filter.
    #[must_use]
    pub fn filter(&self) -> ProblemFilter {
        self.filter
    }

    /// The last explicit workspace fix outcome.
    #[must_use]
    pub fn last_fix_notice(&self) -> Option<&WorkspaceFixNotice> {
        self.last_fix.as_ref()
    }

    /// Whether active-document details are expanded.
    #[must_use]
    pub fn is_expanded(&self, index: usize) -> bool {
        self.rows
            .get(index)
            .is_some_and(|row| self.expanded.contains(&ProblemKey::of(&row.diagnostic)))
    }

    /// Whether a workspace diagnostic's full details are expanded.
    #[must_use]
    pub fn is_workspace_expanded(&self, file: usize, diagnostic: usize) -> bool {
        let Some(file) = self
            .workspace
            .as_ref()
            .and_then(|report| report.files.get(file))
        else {
            return false;
        };
        let Some(diagnostic) = file.diagnostics.as_slice().get(diagnostic) else {
            return false;
        };
        self.workspace_expanded
            .contains(&WorkspaceProblemKey::of(&file.path, diagnostic))
    }

    /// An active-document QuickFix rejection.
    #[must_use]
    pub fn error(&self) -> Option<&str> {
        self.error.as_ref().map(SharedString::as_ref)
    }

    /// Recomputes active-document rows only when its revision changed.
    pub fn recompute(&mut self, cx: &mut Context<Self>) {
        self.gate.ran();
        self.hidden_count = None;
        let current = self.doc.and_then(|doc| {
            self.model.update(cx, |model, cx| {
                let revision = model.document(doc)?.revision();
                let set = model.diagnostics(doc, cx)?;
                let mut diagnostics = set.as_slice().to_vec();
                diagnostics.sort_by(|a, b| {
                    (a.severity, a.code, a.span.start, a.span.end).cmp(&(
                        b.severity,
                        b.code,
                        b.span.start,
                        b.span.end,
                    ))
                });
                Some((revision, diagnostics))
            })
        });
        let Some((revision, diagnostics)) = current else {
            if self.revision.take().is_some() || !self.rows.is_empty() {
                self.rows.clear();
                self.expanded.clear();
                cx.notify();
            }
            return;
        };
        if self.revision == Some(revision)
            && self
                .rows
                .iter()
                .map(|row| &row.diagnostic)
                .eq(diagnostics.iter())
        {
            return;
        }
        self.rows = diagnostics
            .into_iter()
            .map(|diagnostic| ProblemRow {
                diagnostic,
                revision,
            })
            .collect();
        self.expanded.retain(|key| {
            self.rows
                .iter()
                .any(|row| ProblemKey::of(&row.diagnostic) == *key)
        });
        self.revision = Some(revision);
        self.error = None;
        cx.notify();
    }

    /// Selects and reveals an active-document diagnostic's exact source range.
    pub fn click_row(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(index) else {
            return;
        };
        let range = row.diagnostic.span.clone();
        if let Some(path) = self
            .doc
            .and_then(|doc| self.model.read(cx).session().document_path(doc))
            .cloned()
        {
            cx.emit(ProblemsEvent::RevealIn { path, range });
        } else {
            cx.emit(ProblemsEvent::Reveal(range));
        }
    }

    /// Expands or collapses active-document details and CodeActions.
    pub fn toggle_row(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(index) else {
            return;
        };
        let key = ProblemKey::of(&row.diagnostic);
        if !self.expanded.remove(&key) {
            self.expanded.insert(key);
        }
        cx.notify();
    }

    /// Applies one fresh active-document CodeAction as an atomic transaction.
    pub fn apply_quickfix(
        &mut self,
        index: usize,
        action_index: usize,
        cx: &mut Context<Self>,
    ) -> Result<Revision, QuickFixError> {
        let result = self.apply_quickfix_inner(index, action_index, cx);
        if let Err(error) = &result {
            self.recompute(cx);
            self.error = Some(error.to_string().into());
            cx.notify();
        }
        result
    }

    fn apply_quickfix_inner(
        &mut self,
        index: usize,
        action_index: usize,
        cx: &mut Context<Self>,
    ) -> Result<Revision, QuickFixError> {
        if !PLUGIN.enabled(cx) {
            return Err(QuickFixError::ActionUnavailable);
        }
        let doc = self.doc.ok_or(QuickFixError::NoDocument)?;
        let row = self
            .rows
            .get(index)
            .cloned()
            .ok_or(QuickFixError::ActionUnavailable)?;
        let prepared = {
            let model = self.model.read(cx);
            let document = model.document(doc).ok_or(QuickFixError::NoDocument)?;
            prepare_quickfix(document, model.session().lint_config(), &row, action_index)?
        };
        let committed = self
            .model
            .update(cx, |model, cx| {
                model.update_document(doc, cx, |document| {
                    document.commit(
                        None,
                        &prepared.transaction,
                        Some(prepared.revision),
                        Timestamp::from_millis(0),
                    )
                })
            })
            .ok_or(QuickFixError::NoDocument)??;
        let target = self
            .model
            .read(cx)
            .document(doc)
            .map_or(prepared.target, |document| {
                prepared.target.min(document.text().end())
            });
        self.error = None;
        self.recompute(cx);
        cx.emit(ProblemsEvent::Reveal(target..target));
        Ok(committed.revision)
    }

    /// Applies every preferred active-document lint fix as one transaction.
    pub fn apply_lint_fixes(&mut self, cx: &mut Context<Self>) -> Result<Revision, QuickFixError> {
        let result = self.apply_lint_fixes_inner(cx);
        if let Err(error) = &result {
            self.recompute(cx);
            self.error = Some(error.to_string().into());
            cx.notify();
        }
        result
    }

    fn apply_lint_fixes_inner(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Result<Revision, QuickFixError> {
        if !PLUGIN.enabled(cx) {
            return Err(QuickFixError::ActionUnavailable);
        }
        let doc = self.doc.ok_or(QuickFixError::NoDocument)?;
        let expected = self.revision.ok_or(QuickFixError::ActionUnavailable)?;
        let prepared = {
            let model = self.model.read(cx);
            let document = model.document(doc).ok_or(QuickFixError::NoDocument)?;
            prepare_lint_fixes(document, model.session().lint_config(), expected)?
        };
        let committed = self
            .model
            .update(cx, |model, cx| {
                model.update_document(doc, cx, |document| {
                    document.commit(
                        None,
                        &prepared.transaction,
                        Some(prepared.revision),
                        Timestamp::from_millis(0),
                    )
                })
            })
            .ok_or(QuickFixError::NoDocument)??;
        self.error = None;
        self.recompute(cx);
        Ok(committed.revision)
    }

    /// Changes the workspace display filter without changing the report.
    pub fn set_filter(&mut self, filter: ProblemFilter, cx: &mut Context<Self>) {
        self.filter = filter;
        cx.notify();
    }

    /// Starts a fresh background scan, cancelling the previous generation.
    pub fn scan_workspace(&mut self, cx: &mut Context<Self>) {
        if !PLUGIN.enabled(cx) {
            return;
        }
        self.invalidate_scan();
        let generation = self.scan_generation;
        let snapshot = self.model.read(cx).session().diagnostics_snapshot();
        let task = ScanTask::start(
            self.model.read(cx).task_center(),
            TaskKind::Check,
            Scope::Workspace,
            "tasks.workspace_check",
            cx,
        );
        self.scan_cancel = Some(task.cancel.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let report = task
                .run(cx, move |cancel, progress| {
                    snapshot.scan_with_progress(cancel, |update| progress.report(update))
                })
                .await;
            let cancelled = cx.update(|cx| task.finish(Completion::Succeeded, String::new(), cx));
            this.update(cx, |this, cx| {
                if this.scan_generation != generation {
                    return;
                }
                this.scan_cancel = None;
                if cancelled {
                    cx.notify();
                    return;
                }
                let stale = {
                    let model = this.model.read(cx);
                    report.files.iter().any(|file| {
                        file.document.is_some_and(|id| {
                            model
                                .document(id)
                                .is_none_or(|document| document.revision() != file.revision)
                        })
                    })
                };
                if stale {
                    this.schedule_workspace_scan(cx);
                    return;
                }
                this.workspace = Some(report);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Cancels the running or debounced scan and discards its eventual result.
    pub fn cancel_workspace_scan(&mut self, cx: &mut Context<Self>) {
        self.invalidate_scan();
        cx.notify();
    }

    fn invalidate_scan(&mut self) {
        if let Some(cancel) = self.scan_cancel.take() {
            cancel.cancel();
        }
        self.rescan = None;
        self.scan_generation = self.scan_generation.wrapping_add(1);
    }

    fn schedule_workspace_scan(&mut self, cx: &mut Context<Self>) {
        if !PLUGIN.enabled(cx) || !self.gate.is_visible() || self.fix_cancel.is_some() {
            return;
        }
        self.invalidate_scan();
        self.rescan = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(RESCAN_DEBOUNCE).await;
            this.update(cx, |this, cx| this.scan_workspace(cx)).ok();
        }));
    }

    /// Opens a workspace diagnostic in its document at the exact range.
    pub fn click_workspace_row(&mut self, file: usize, diagnostic: usize, cx: &mut Context<Self>) {
        if let Some((path, range)) = self.workspace_location(file, diagnostic) {
            cx.emit(ProblemsEvent::RevealIn { path, range });
        }
    }

    fn workspace_location(
        &self,
        file: usize,
        diagnostic: usize,
    ) -> Option<(WorkspacePath, Range<BufferOffset>)> {
        let file = self.workspace.as_ref()?.files.get(file)?;
        let diagnostic = file.diagnostics.as_slice().get(diagnostic)?;
        Some((file.path.clone(), diagnostic.span.clone()))
    }

    /// Expands/collapses one workspace diagnostic.
    pub fn toggle_workspace_row(&mut self, file: usize, diagnostic: usize, cx: &mut Context<Self>) {
        let Some(file) = self
            .workspace
            .as_ref()
            .and_then(|report| report.files.get(file))
        else {
            return;
        };
        let Some(diagnostic) = file.diagnostics.as_slice().get(diagnostic) else {
            return;
        };
        let key = WorkspaceProblemKey::of(&file.path, diagnostic);
        if !self.workspace_expanded.remove(&key) {
            self.workspace_expanded.insert(key);
        }
        cx.notify();
    }

    /// Applies all stable fixes to one scanned file.
    pub fn apply_workspace_file_fixes(
        &mut self,
        file: usize,
        cx: &mut Context<Self>,
    ) -> Option<Result<WorkspaceFixOutcome, WorkspaceFixError>> {
        if !PLUGIN.enabled(cx) {
            return None;
        }
        let file = self.workspace.as_ref()?.files.get(file)?.clone();
        let path = file.path.clone();
        let mut report = self.model.update(cx, |model, cx| {
            model.apply_workspace_fixes(std::slice::from_ref(&file), cx)
        });
        let result = report.files.pop()?.result;
        self.last_fix = Some(WorkspaceFixNotice::one(&path, &result));
        self.scan_workspace(cx);
        Some(result)
    }

    /// Applies stable fixes independently to every fixable scanned file.
    pub fn apply_workspace_fixes(&mut self, cx: &mut Context<Self>) -> WorkspaceFixReport {
        if !PLUGIN.enabled(cx) {
            return WorkspaceFixReport::default();
        }
        let files = self
            .workspace
            .as_ref()
            .map(|report| report.files.clone())
            .unwrap_or_default();
        let report = self
            .model
            .update(cx, |model, cx| model.apply_workspace_fixes(&files, cx));
        self.last_fix = Some(WorkspaceFixNotice::from_report(&report));
        self.scan_workspace(cx);
        report
    }

    fn start_workspace_fixes(&mut self, cx: &mut Context<Self>) {
        if !PLUGIN.enabled(cx) || self.fix_cancel.is_some() {
            return;
        }
        let files: Vec<_> = self
            .workspace
            .iter()
            .flat_map(|report| &report.files)
            .filter(|file| file.has_safe_fixes())
            .cloned()
            .collect();
        if files.is_empty() {
            return;
        }
        let cancel = ScanCancel::new();
        self.fix_cancel = Some(cancel.clone());
        let stop = cancel.clone();
        let model = self.model.downgrade();
        let snapshot = Arc::new(self.model.read(cx).session().diagnostics_snapshot());
        let total = files.len();
        let task = TaskHandle::start(
            self.model.read(cx).task_center(),
            TaskKind::Check,
            Scope::Workspace,
            crate::i18n::tr("tasks.workspace_fix").to_string(),
            Progress::Count {
                label: "tasks.files",
                done: 0,
                total,
            },
            move || stop.cancel(),
            cx,
        );
        cx.notify();
        cx.spawn(async move |this, cx| {
            let mut report = WorkspaceFixReport::default();
            for file in files {
                if cancel.is_cancelled() {
                    break;
                }
                let snapshot = snapshot.clone();
                let stop = cancel.clone();
                let (file, plan) = cx
                    .background_executor()
                    .spawn(async move {
                        let plan = snapshot.prepare_safe_fix(&file, &stop);
                        (file, plan)
                    })
                    .await;
                let Some(plan) = plan.filter(|_| !cancel.is_cancelled()) else {
                    break;
                };
                let result = match plan {
                    Ok(plan) => {
                        let applied = model.update(cx, |model, cx| {
                            (!cancel.is_cancelled() && PLUGIN.enabled(cx))
                                .then(|| model.apply_prepared_safe_fix(&file, plan, cx))
                        });
                        let Ok(Some(applied)) = applied else {
                            cancel.cancel();
                            break;
                        };
                        applied
                    }
                    Err(error) => Err(error),
                };
                report.files.push(WorkspaceFixFileResult {
                    path: file.path,
                    result,
                });
                if let Some(task) = &task {
                    cx.update(|cx| {
                        task.report(
                            Progress::Count {
                                label: "tasks.files",
                                done: report.files.len(),
                                total,
                            },
                            cx,
                        )
                    });
                }
            }
            let summary = WorkspaceFixNotice::from_report(&report);
            let outcome = if cancel.is_cancelled() {
                Completion::Cancelled
            } else if summary.failed > 0 {
                Completion::Failed
            } else {
                Completion::Succeeded
            };
            if let Some(task) = task {
                let message = crate::i18n::text(
                    "problems.fix_summary",
                    &[
                        ("changed".into(), summary.changed.to_string()),
                        ("failed".into(), summary.failed.to_string()),
                    ],
                    &format!("{} files fixed, {} failed", summary.changed, summary.failed),
                )
                .to_string();
                let warnings = summary
                    .failures
                    .iter()
                    .map(|(path, error)| format!("{path}: {error}"))
                    .collect();
                cx.update(|cx| task.finish(outcome, message, warnings, None, cx));
            }
            let _ = this.update(cx, |this, cx| {
                if !this
                    .fix_cancel
                    .as_ref()
                    .is_some_and(|active| active.same_operation(&cancel))
                {
                    return;
                }
                this.fix_cancel = None;
                this.last_fix = Some(summary);
                if !report.files.is_empty() {
                    this.scan_workspace(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Applies one current structured action to any scanned open/disk file.
    pub fn apply_workspace_quickfix(
        &mut self,
        file: usize,
        diagnostic: usize,
        action: usize,
        cx: &mut Context<Self>,
    ) -> Option<Result<WorkspaceFixOutcome, WorkspaceFixError>> {
        if !PLUGIN.enabled(cx) {
            return None;
        }
        let file = self.workspace.as_ref()?.files.get(file)?.clone();
        let diagnostic = file.diagnostics.as_slice().get(diagnostic)?.clone();
        let action = diagnostic.fixes.get(action)?.kind;
        let path = file.path.clone();
        let result = self.model.update(cx, |model, cx| {
            model.apply_workspace_quickfix(&file, &diagnostic, action, cx)
        });
        self.last_fix = Some(WorkspaceFixNotice::one(&path, &result));
        if let Ok(outcome) = &result {
            cx.emit(ProblemsEvent::RevealIn {
                path: path.clone(),
                range: outcome.target..outcome.target,
            });
        }
        self.scan_workspace(cx);
        Some(result)
    }
}

impl Drop for ProblemsPanel {
    fn drop(&mut self) {
        if let Some(cancel) = self.scan_cancel.take() {
            cancel.cancel();
        }
    }
}

fn severity_label(severity: DiagnosticSeverity) -> SharedString {
    match severity {
        DiagnosticSeverity::Error => crate::i18n::tr("problems.severity_error"),
        DiagnosticSeverity::Warning => crate::i18n::tr("problems.severity_warning"),
        DiagnosticSeverity::Info => crate::i18n::tr("problems.severity_info"),
    }
}

impl Render for ProblemsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::current(cx);
        let shell = theme.shell;
        let problem_count = self.workspace.as_ref().map_or(0, |report| {
            report
                .files
                .iter()
                .flat_map(|file| file.diagnostics.iter())
                .filter(|diagnostic| self.filter.admits(diagnostic))
                .count()
        });
        let tone = if self.workspace.as_ref().is_some_and(|report| {
            report.files.iter().any(|file| {
                file.diagnostics
                    .iter()
                    .any(|diagnostic| diagnostic.severity == DiagnosticSeverity::Error)
            })
        }) {
            BadgeTone::Danger
        } else if problem_count > 0 {
            BadgeTone::Warning
        } else {
            BadgeTone::Neutral
        };
        let scanning = self.is_scanning();
        let fixable = self
            .workspace
            .as_ref()
            .is_some_and(|report| report.fixable_file_count() > 0);

        let header = div()
            .flex_none()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(shell.gap))
            .p(px(shell.panel_padding))
            .border_b_1()
            .border_color(shell.border)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(shell.gap))
                    .child(
                        div()
                            .text_size(px(shell.ui_font_size + 4.0))
                            .child(crate::i18n::tr("problems.workspace_title")),
                    )
                    .child(CountBadge::new(problem_count).tone(tone)),
            )
            .child(
                div()
                    .text_color(theme.text_muted)
                    .whitespace_normal()
                    .child(crate::i18n::tr("problems.workspace_description")),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap(px(shell.gap))
                    .child(
                        Button::new("workspace-scan")
                            .label(crate::i18n::tr("problems.scan"))
                            .icon(Icon::Refresh)
                            .small()
                            .loading(scanning)
                            .disabled(scanning)
                            .on_click(cx.listener(|this, _, _, cx| this.scan_workspace(cx))),
                    )
                    .when(scanning, |row| {
                        row.child(
                            Button::new("workspace-cancel-scan")
                                .label(crate::i18n::tr("problems.cancel_scan"))
                                .ghost()
                                .small()
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.cancel_workspace_scan(cx)),
                                ),
                        )
                    })
                    .child(
                        Button::new("workspace-fix-all")
                            .label(crate::i18n::tr("problems.fix_safe_all"))
                            .primary()
                            .small()
                            .disabled(scanning || !fixable || self.fix_cancel.is_some())
                            .on_click(cx.listener(|this, _, _, cx| this.start_workspace_fixes(cx))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap(px(shell.space_xs))
                    .children(
                        [
                            (ProblemFilter::All, "problems.filter_all"),
                            (ProblemFilter::Errors, "problems.filter_errors"),
                            (ProblemFilter::Fixable, "problems.filter_fixable"),
                        ]
                        .into_iter()
                        .map(|(filter, label)| {
                            Button::new(match filter {
                                ProblemFilter::All => "problems-filter-all",
                                ProblemFilter::Errors => "problems-filter-errors",
                                ProblemFilter::Fixable => "problems-filter-fixable",
                            })
                            .label(crate::i18n::tr(label))
                            .ghost()
                            .small()
                            .selected(self.filter == filter)
                            .toggled(self.filter == filter)
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.set_filter(filter, cx)),
                            )
                        }),
                    ),
            );

        let summary = self.workspace.as_ref().map(|report| {
            crate::i18n::text(
                "problems.scan_summary",
                &[
                    ("files".to_owned(), report.files.len().to_string()),
                    ("problems".to_owned(), report.problem_count().to_string()),
                    ("skipped".to_owned(), report.skipped.len().to_string()),
                ],
                &format!(
                    "{} files scanned · {} problems · {} skipped",
                    report.files.len(),
                    report.problem_count(),
                    report.skipped.len()
                ),
            )
        });

        let mut body = div()
            .id("workspace-problems-list")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .track_scroll(&self.workspace_scroll)
            .flex()
            .flex_col();
        if let Some(report) = &self.workspace {
            let mut visible = 0;
            for (file_index, file) in report.files.iter().enumerate() {
                let diagnostics = file
                    .diagnostics
                    .iter()
                    .enumerate()
                    .filter(|(_, diagnostic)| self.filter.admits(diagnostic))
                    .collect::<Vec<_>>();
                if diagnostics.is_empty() {
                    continue;
                }
                visible += diagnostics.len();
                body = body.child(self.render_file(file_index, file, diagnostics, cx));
            }
            if visible == 0 {
                body = body.child(
                    div()
                        .flex_1()
                        .items_center()
                        .justify_center()
                        .p(px(shell.panel_padding))
                        .child(
                            EmptyState::new(
                                if report.problem_count() == 0 {
                                    Icon::Success
                                } else {
                                    Icon::Search
                                },
                                if report.problem_count() == 0 {
                                    crate::i18n::tr("problems.workspace_none")
                                } else {
                                    crate::i18n::tr("problems.no_filter_results")
                                },
                            )
                            .description(crate::i18n::tr(
                                if report.problem_count() == 0 {
                                    "problems.workspace_none_description"
                                } else {
                                    "problems.no_filter_results_description"
                                },
                            )),
                        ),
                );
            }
            if !report.skipped.is_empty() {
                body = body.child(
                    div()
                        .flex_none()
                        .flex()
                        .flex_col()
                        .gap(px(shell.space_xs))
                        .p(px(shell.panel_padding))
                        .border_t_1()
                        .border_color(shell.border)
                        .text_color(theme.callout_warning)
                        .child(crate::i18n::tr("problems.skipped_title"))
                        .children(report.skipped.iter().map(|path| {
                            div()
                                .text_color(theme.text_muted)
                                .child(path.as_str().to_owned())
                        })),
                );
            }
        } else {
            body = body.child(
                div()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .p(px(shell.panel_padding))
                    .child(
                        EmptyState::new(Icon::TextSearch, crate::i18n::tr("problems.scanning"))
                            .description(crate::i18n::tr("problems.scanning_description")),
                    ),
            );
        }

        div()
            .size_full()
            .min_w_0()
            .flex()
            .flex_col()
            .track_focus(&self.page_focus)
            .child(header)
            .children(summary.map(|summary| {
                div()
                    .flex_none()
                    .px(px(shell.panel_padding))
                    .py(px(shell.space_xs))
                    .text_color(theme.text_muted)
                    .child(summary)
            }))
            .children(self.last_fix.clone().map(|notice| {
                let mut result = div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap(px(shell.space_xs))
                    .px(px(shell.panel_padding))
                    .pb(px(shell.gap))
                    .child(crate::i18n::text(
                        "problems.fix_summary",
                        &[
                            ("changed".to_owned(), notice.changed.to_string()),
                            ("failed".to_owned(), notice.failed.to_string()),
                        ],
                        &format!(
                            "Fix result: {} files changed, {} failed",
                            notice.changed, notice.failed
                        ),
                    ));
                for (path, error) in notice.failures {
                    result = result.child(
                        div()
                            .whitespace_normal()
                            .text_color(theme.math_error)
                            .child(format!("{}: {error}", path.as_str())),
                    );
                }
                result
            }))
            .child(crate::components::test_target(body))
    }
}

impl ProblemsPanel {
    fn render_file(
        &self,
        file_index: usize,
        file: &WorkspaceDiagnosticFile,
        diagnostics: Vec<(usize, &Diagnostic)>,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let theme = Theme::current(cx);
        let shell = theme.shell;
        div()
            .flex_none()
            .w_full()
            .flex()
            .flex_col()
            .border_b_1()
            .border_color(shell.border)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(shell.gap))
                    .px(px(shell.panel_padding))
                    .py(px(shell.gap))
                    .bg(shell.sidebar_background)
                    .child(Icon::FileText.element().size(shell.ui_font_size))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(file.path.as_str().to_owned()),
                    )
                    .child(CountBadge::new(file.diagnostics.len()))
                    .when(file.has_safe_fixes(), |row| {
                        row.child(
                            Button::new(format!("workspace-fix-file-{file_index}"))
                                .label(crate::i18n::tr("problems.fix_safe_file"))
                                .ghost()
                                .small()
                                .disabled(self.is_scanning())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let _ = this.apply_workspace_file_fixes(file_index, cx);
                                })),
                        )
                    }),
            )
            .children(
                diagnostics
                    .into_iter()
                    .map(|(diagnostic_index, diagnostic)| {
                        self.render_workspace_row(file_index, diagnostic_index, diagnostic, cx)
                    }),
            )
    }

    fn render_workspace_row(
        &self,
        file_index: usize,
        diagnostic_index: usize,
        diagnostic: &Diagnostic,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let theme = Theme::current(cx);
        let shell = theme.shell;
        let expanded = self.is_workspace_expanded(file_index, diagnostic_index);
        let severity_color = match diagnostic.severity {
            DiagnosticSeverity::Error => theme.math_error,
            DiagnosticSeverity::Warning => theme.callout_warning,
            DiagnosticSeverity::Info => theme.link,
        };
        let severity_icon = match diagnostic.severity {
            DiagnosticSeverity::Error => Icon::Error,
            DiagnosticSeverity::Warning => Icon::Warning,
            DiagnosticSeverity::Info => Icon::Info,
        };
        let jump = ListRow::new(
            format!("problem-jump-{file_index}-{diagnostic_index}"),
            crate::i18n::diagnostic_message(diagnostic),
        )
        .icon(severity_icon)
        .icon_color(severity_color)
        .detail(diagnostic.code.as_str())
        .on_click(cx.listener(move |this, _, _, cx| {
            this.click_workspace_row(file_index, diagnostic_index, cx);
        }));
        let disclosure = icon_button(
            format!("problem-expand-{file_index}-{diagnostic_index}"),
            if expanded {
                Icon::ChevronDown
            } else {
                Icon::ChevronRight
            },
            if expanded {
                crate::i18n::tr("problems.collapse_details")
            } else {
                crate::i18n::tr("problems.expand_details")
            },
        )
        .inline_icon()
        .on_click(cx.listener(move |this, _, _, cx| {
            this.toggle_workspace_row(file_index, diagnostic_index, cx);
        }));
        let mut item = div()
            .flex()
            .flex_col()
            .border_t_1()
            .border_color(shell.border)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .child(disclosure)
                    .child(div().flex_1().min_w_0().child(jump)),
            );
        if expanded {
            let args = diagnostic
                .args
                .iter()
                .map(|(name, value)| div().child(format!("{name}: {value}")));
            item =
                item.child(
                    div()
                        .px(px(shell.panel_padding + shell.indent_step))
                        .pb(px(shell.panel_padding))
                        .flex()
                        .flex_col()
                        .gap(px(shell.gap))
                        .text_color(theme.text_muted)
                        .child(crate::i18n::diagnostic_message(diagnostic))
                        .child(crate::i18n::text(
                            "problems.rule",
                            &[
                                ("code".to_owned(), diagnostic.code.as_str().to_owned()),
                                (
                                    "severity".to_owned(),
                                    severity_label(diagnostic.severity).to_string(),
                                ),
                                ("start".to_owned(), diagnostic.span.start.get().to_string()),
                                ("end".to_owned(), diagnostic.span.end.get().to_string()),
                            ],
                            &format!(
                                "Rule: {} · {} · bytes {}..{}",
                                diagnostic.code.as_str(),
                                severity_label(diagnostic.severity),
                                diagnostic.span.start.get(),
                                diagnostic.span.end.get()
                            ),
                        ))
                        .children(args)
                        .children(diagnostic.fixes.iter().enumerate().map(
                            |(action_index, action)| {
                                Button::new(format!(
                                "workspace-quickfix-{file_index}-{diagnostic_index}-{action_index}"
                            ))
                            .label(crate::i18n::fix_title(diagnostic, action))
                            .ghost()
                            .small()
                            .selected(action.is_preferred)
                            .toggled(action.is_preferred)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let _ = this.apply_workspace_quickfix(
                                    file_index,
                                    diagnostic_index,
                                    action_index,
                                    cx,
                                );
                            }))
                            },
                        )),
                );
        }
        item
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pica_markdown::{DialectFlags, diagnostics};

    fn document(source: &str) -> DocumentSession {
        DocumentSession::from_bytes(source.as_bytes(), DialectFlags::pica()).expect("document")
    }

    fn row(document: &DocumentSession, code: DiagnosticCode) -> ProblemRow {
        let diagnostic = diagnostics(document.syntax(), document.text())
            .iter()
            .find(|diagnostic| diagnostic.code == code)
            .expect("diagnostic")
            .clone();
        ProblemRow {
            diagnostic,
            revision: document.revision(),
        }
    }

    #[test]
    fn unclosed_code_and_math_have_guarded_multi_strategy_fixes() {
        for (source, code) in [
            (
                "# 中文 🙂\r\n\r\n```rust\r\nfn main() {}\r\n",
                DiagnosticCode::Vmd001,
            ),
            ("# 中文 🙂\r\n\r\n$$\r\n\\alpha\r\n", DiagnosticCode::Vmd002),
        ] {
            let mut document = document(source);
            let row = row(&document, code);
            assert!(row.diagnostic.fixes.len() >= 2);
            let prepared =
                prepare_quickfix(&document, &LintConfig::default(), &row, 0).expect("fresh fix");
            document
                .commit(
                    None,
                    &prepared.transaction,
                    Some(prepared.revision),
                    Timestamp::from_millis(0),
                )
                .expect("apply");
            assert!(
                !diagnostics(document.syntax(), document.text())
                    .iter()
                    .any(|d| d.code == code)
            );
            assert!(matches!(
                prepare_quickfix(&document, &LintConfig::default(), &row, 0),
                Err(QuickFixError::Stale { .. })
            ));
        }
    }

    #[test]
    fn table_quickfix_preserves_cjk_emoji_and_crlf() {
        let source = "| 名 🙂 | B |\r\n| --- | --- |\r\n| 值 |\r\n";
        let mut document = document(source);
        let row = row(&document, DiagnosticCode::Vmd104);
        let prepared = prepare_quickfix(&document, &LintConfig::default(), &row, 0).expect("fix");
        document
            .commit(
                None,
                &prepared.transaction,
                Some(prepared.revision),
                Timestamp::from_millis(0),
            )
            .expect("apply");
        assert_eq!(
            document.text().to_string(),
            "| 名 🙂 | B |\r\n| --- | --- |\r\n| 值 | |\r\n"
        );
        assert!(
            !diagnostics(document.syntax(), document.text())
                .iter()
                .any(|d| d.code == DiagnosticCode::Vmd104)
        );
    }

    #[test]
    fn an_unknown_action_never_creates_a_transaction() {
        let document = document("```\nbody\n");
        let row = row(&document, DiagnosticCode::Vmd001);
        assert!(matches!(
            prepare_quickfix(&document, &LintConfig::default(), &row, usize::MAX),
            Err(QuickFixError::ActionUnavailable)
        ));
    }
}
