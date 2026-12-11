//! Workspace Problems page (`markdown_checks` plugin) for `pica-ui`.
//!
//! Runs whole-workspace Markdown diagnostics off the UI thread over an
//! immutable [`pica_workspace::WorkspaceDiagnosticsSnapshot`] via Rune's
//! [`rune::Latest`] latest-wins worker pool (250 ms debounced for edits,
//! immediate for explicit scans, cooperatively cancellable, and
//! revision-guarded on publish). Document text always stays in
//! `pica-buffer::Rope` / `DocumentSession`.

use std::borrow::Cow;
use std::collections::{BTreeSet, HashSet};
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

#[cfg(test)]
use pica_buffer::Timestamp;
use pica_buffer::{BufferOffset, Revision, Transaction};
use pica_editor::{DocumentSession, SessionError};
use pica_markdown::{
    CodeAction, Diagnostic, DiagnosticCode, DiagnosticSeverity, LintConfig, LintFixError,
    diagnostics_with_lints, preferred_lint_edits,
};
use pica_workbench::PanelGate;
use pica_workspace::{
    DocumentId, ScanCancel, WorkspaceDiagnosticReport, WorkspaceDiagnosticsCancel,
    WorkspaceFixError, WorkspaceFixOutcome, WorkspaceFixReport, WorkspacePath, WorkspaceSession,
    safe_workspace_fix_edits,
};
use rune::{
    Color, Cursor, El, GrowthSpec, Latest, ScrollSpec, TextStyle, Tx, Waker, col, el, row, spacer,
    text,
};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Kit, Loader, ScrollBar as _,
    SegmentedControl,
};

use crate::i18n::{diagnostic_message, fix_title, text as i18n_text, tr};
use crate::theme::WorkbenchTheme;

/// Debounce window before starting a background workspace rescan after edits.
pub(crate) const RESCAN_DEBOUNCE: Duration = Duration::from_millis(250);
/// Root element key for the Workspace Problems page.
pub(crate) const PROBLEMS_PAGE_KEY: &str = "workspace-problems-page";
/// Scroll viewport key for the virtualized diagnostics list.
pub(crate) const PROBLEMS_SCROLL_KEY: &str = "workspace-problems-scroll";
/// Virtual list key inside the Problems scroll viewport.
pub(crate) const PROBLEMS_LIST_KEY: &str = "workspace-problems-list";

/// Which workspace diagnostics the Problems page displays.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum ProblemFilter {
    /// Every diagnostic across the workspace.
    #[default]
    All,
    /// Only error-severity diagnostics.
    Errors,
    /// Diagnostics offering at least one structured [`CodeAction`].
    Fixable,
}

impl ProblemFilter {
    /// Returns whether `diagnostic` matches this filter.
    #[must_use]
    pub(crate) fn admits(self, diagnostic: &Diagnostic) -> bool {
        match self {
            Self::All => true,
            Self::Errors => diagnostic.severity == DiagnosticSeverity::Error,
            Self::Fixable => !diagnostic.fixes.is_empty(),
        }
    }

    /// Segment index for [`SegmentedControl`].
    #[must_use]
    pub(crate) const fn index(self) -> usize {
        match self {
            Self::All => 0,
            Self::Errors => 1,
            Self::Fixable => 2,
        }
    }

    /// Maps a [`SegmentedControl`] segment index back to a filter.
    #[must_use]
    pub(crate) const fn from_index(index: usize) -> Self {
        match index {
            1 => Self::Errors,
            2 => Self::Fixable,
            _ => Self::All,
        }
    }
}

/// Cached workspace diagnostic totals for O(1) status-bar and filter badges.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ProblemCounts {
    /// Total diagnostics across all scanned files.
    pub total: usize,
    /// Error-severity diagnostics.
    pub errors: usize,
    /// Warning-severity diagnostics.
    pub warnings: usize,
    /// Info-severity diagnostics.
    pub info: usize,
    /// Diagnostics with at least one structured QuickFix.
    pub fixable: usize,
    /// Files with at least one safe batch fix.
    pub fixable_files: usize,
}

/// One active-document diagnostic paired with the revision that produced it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProblemRow {
    /// Structured diagnostic; display text is never reparsed.
    pub diagnostic: Diagnostic,
    /// Document revision from which `diagnostic` was computed.
    pub revision: Revision,
}

/// Why an active-document QuickFix was not applied.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum QuickFixError {
    /// There is no focused document.
    #[error("no document is focused")]
    NoDocument,
    /// The visible diagnostic was computed from an older document revision.
    #[error("the diagnostic is stale (revision {expected:?}, current {current:?})")]
    Stale {
        expected: Revision,
        current: Revision,
    },
    /// The current CST no longer has this diagnostic or action.
    #[error("the diagnostic or QuickFix is no longer available")]
    ActionUnavailable,
    /// The initiating pane is in read-only mode.
    #[error("cannot apply QuickFix while in read-only mode")]
    ReadOnly,
    /// The lint fixes overlap and cannot form one atomic transaction.
    #[error(transparent)]
    Lint(#[from] LintFixError),
    /// The document session rejected the transaction.
    #[error(transparent)]
    Session(#[from] SessionError),
}

/// Persistent summary of the last explicit workspace fix operation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct WorkspaceFixNotice {
    /// Successfully changed files.
    pub changed: usize,
    /// Files rejected by freshness, action, transaction, or save gates.
    pub failed: usize,
    /// Per-file error descriptions (no document text is copied here).
    pub failures: Vec<(WorkspacePath, String)>,
}

impl WorkspaceFixNotice {
    /// Builds a notice from a batch [`WorkspaceFixReport`].
    #[must_use]
    pub(crate) fn from_report(report: &WorkspaceFixReport) -> Self {
        let failures = report
            .files
            .iter()
            .filter_map(|f| {
                f.result
                    .as_ref()
                    .err()
                    .map(|e| (f.path.clone(), e.to_string()))
            })
            .collect();
        Self {
            changed: report.changed_files(),
            failed: report.failed_files(),
            failures,
        }
    }

    /// Builds a notice from a single-file fix outcome.
    #[must_use]
    pub(crate) fn one(
        path: &WorkspacePath,
        result: &Result<WorkspaceFixOutcome, WorkspaceFixError>,
    ) -> Self {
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

    /// Localized one-line summary for notices and banners.
    #[must_use]
    pub(crate) fn summary_text(&self) -> String {
        i18n_text(
            "problems.fix_summary",
            &[
                ("changed".to_owned(), self.changed.to_string()),
                ("failed".to_owned(), self.failed.to_string()),
            ],
            &format!(
                "Fix result: {} files changed, {} failed",
                self.changed, self.failed
            ),
        )
    }
}

/// Host effects emitted by the Problems page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ProblemsAction {
    /// Open `path` and select/reveal `range` in the editor.
    RevealRange {
        path: String,
        range: Range<BufferOffset>,
    },
    /// A QuickFix or safe batch fix mutated `path`; refresh open views/tabs.
    AppliedFix {
        path: String,
        /// Open document identity mutated in memory, or `None` for disk-only files.
        document: Option<DocumentId>,
    },
    /// Informational or error notice for the workbench status/toast host.
    Notice(String),
}

/// Interactive UI commands dispatched from [`view`] into [`ProblemsState::handle_command`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ProblemsCommand {
    /// Switch the active [`ProblemFilter`].
    SetFilter(ProblemFilter),
    /// Start an immediate whole-workspace scan.
    ScanWorkspace,
    /// Cancel any in-flight or debounced workspace scan.
    CancelScan,
    /// Expand or collapse full diagnostic rule details and alternative fixes.
    ToggleExpanded {
        file_index: usize,
        diagnostic_index: usize,
    },
    /// Jump to a workspace diagnostic in the editor.
    Reveal {
        file_index: usize,
        diagnostic_index: usize,
    },
    /// Apply one structured [`CodeAction`] to a workspace file.
    ApplyQuickFix {
        file_index: usize,
        diagnostic_index: usize,
        action_index: usize,
    },
    /// Apply all safe fixes for one scanned file.
    ApplyFileSafeFixes { file_index: usize },
    /// Apply all safe fixes across every fixable scanned file.
    ApplyAllSafeFixes,
    /// Clear the persistent last-fix banner.
    DismissFixNotice,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct WorkspaceProblemKey {
    path: WorkspacePath,
    code: DiagnosticCode,
    start: BufferOffset,
    end: BufferOffset,
}

impl WorkspaceProblemKey {
    fn of(path: &WorkspacePath, d: &Diagnostic) -> Self {
        Self {
            path: path.clone(),
            code: d.code,
            start: d.span.start,
            end: d.span.end,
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
    let requested = row
        .diagnostic
        .fixes
        .get(action_index)
        .ok_or(QuickFixError::ActionUnavailable)?;
    let fresh = diagnostics_with_lints(document.syntax(), document.text(), config);
    let current_diag = fresh
        .iter()
        .find(|c| **c == row.diagnostic)
        .ok_or(QuickFixError::ActionUnavailable)?;
    let action = current_diag
        .fixes
        .iter()
        .find(|a| a.kind == requested.kind)
        .ok_or(QuickFixError::ActionUnavailable)?;
    if action.edits.is_empty() {
        return Err(QuickFixError::ActionUnavailable);
    }
    Ok(PreparedFix {
        transaction: Transaction::new(action.edits.clone()),
        revision: current,
        target: current_diag.span.start,
    })
}

fn prepare_lint_fixes(
    document: &DocumentSession,
    config: &LintConfig,
    expected: Revision,
) -> Result<(Transaction, Revision), QuickFixError> {
    let current = document.revision();
    if current != expected {
        return Err(QuickFixError::Stale { expected, current });
    }
    let set = diagnostics_with_lints(document.syntax(), document.text(), config);
    let edits = preferred_lint_edits(&set)?;
    if edits.is_empty() {
        return Err(QuickFixError::ActionUnavailable);
    }
    Ok((Transaction::new(edits), current))
}

/// Top-level block threshold above which full active-document lint & resource
/// checks run asynchronously off the UI thread via `AnalysisSnapshot`.
const ASYNC_ACTIVE_DIAG_THRESHOLD: usize = 64;

struct ActiveDocDiagOutcome {
    generation: u64,
    document: DocumentId,
    revision: Revision,
    diagnostics: Vec<Diagnostic>,
}

struct ScanOutcome {
    generation: u64,
    report: WorkspaceDiagnosticReport,
}

#[derive(Clone, Debug)]
struct DisplayRow {
    key: String,
    kind: DisplayRowKind,
}

#[derive(Clone, Debug)]
enum DisplayRowKind {
    FileHeader {
        file_index: usize,
        path: WorkspacePath,
        visible_count: usize,
        total_count: usize,
        has_safe_fixes: bool,
        safe_edit_count: usize,
    },
    Diagnostic {
        file_index: usize,
        diagnostic_index: usize,
        diagnostic: Diagnostic,
        expanded: bool,
    },
    SkippedHeader {
        count: usize,
    },
    SkippedFile {
        path: WorkspacePath,
    },
}

/// Main-pane Workspace Problems state and background diagnostic scan coordinator.
pub(crate) struct ProblemsState {
    enabled: bool,
    gate: PanelGate,
    active_doc: Option<DocumentId>,
    active_revision: Option<Revision>,
    active_rows: Vec<ProblemRow>,
    workspace: Option<WorkspaceDiagnosticReport>,
    counts: ProblemCounts,
    filter: ProblemFilter,
    expanded: HashSet<WorkspaceProblemKey>,
    last_fix: Option<WorkspaceFixNotice>,
    error: Option<String>,
    scan_generation: u64,
    report_generation: u64,
    rows_version: u64,
    scan_cancel: Option<WorkspaceDiagnosticsCancel>,
    debounced_scan: Latest<ScanOutcome>,
    immediate_scan: Latest<ScanOutcome>,
    active_scan_generation: u64,
    active_scan_cancel: Option<ScanCancel>,
    active_scan: Latest<Option<ActiveDocDiagOutcome>>,
    has_waker: bool,
    display_rows: Vec<DisplayRow>,
}

impl Default for ProblemsState {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for ProblemsState {
    fn drop(&mut self) {
        self.invalidate_scan();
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

    /// Whether the `markdown_checks` plugin is currently active.
    #[must_use]
    pub(crate) fn is_enabled(&self) -> bool {
        self.enabled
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

    /// Whether the Problems page is currently visible on screen.
    #[must_use]
    pub(crate) fn is_visible(&self) -> bool {
        self.gate.is_visible()
    }

    /// Number of times active-document diagnostics were recomputed via [`PanelGate`].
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
        let Some(id) = self.enabled.then_some(self.active_doc).flatten() else {
            self.active_rows.clear();
            self.active_revision = None;
            return;
        };
        let Some(document) = workspace.document(id) else {
            self.active_rows.clear();
            self.active_revision = None;
            return;
        };
        let revision = document.revision();
        let async_live = self.has_waker && !(cfg!(test) || rune::is_headless());
        if async_live || document.syntax().top_level_count() > ASYNC_ACTIVE_DIAG_THRESHOLD {
            // In live UI windows (for ANY block count) or >64-block documents, NEVER
            // probe local file/image paths synchronously on the UI thread!
            // Refresh pure in-memory CST syntax/lint diagnostics at 0ms while retaining
            // any still-in-bounds cached resource rows until the background worker lands.
            if document.syntax().top_level_count() <= ASYNC_ACTIVE_DIAG_THRESHOLD {
                let doc_end = document.text().end();
                let mut diagnostics: Vec<Diagnostic> =
                    workspace.diagnostics(document).as_slice().to_vec();
                for prev in &self.active_rows {
                    if prev.diagnostic.code.as_str().starts_with("VMD2")
                        && prev.diagnostic.span.end <= doc_end
                        && !diagnostics.iter().any(|d| {
                            d.code == prev.diagnostic.code && d.span == prev.diagnostic.span
                        })
                    {
                        diagnostics.push(prev.diagnostic.clone());
                    }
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
            } else if self.active_revision != Some(revision) {
                self.active_rows.clear();
                self.active_revision = None;
            }
            self.error = None;
            self.schedule_active_doc_scan(id, workspace);
            return;
        }
        self.cancel_active_doc_scan();
        let mut diagnostics = workspace.diagnostics_with_resources(id).as_slice().to_vec();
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

    /// Latest QuickFix or scan error message.
    #[must_use]
    pub(crate) fn error(&self) -> Option<&str> {
        self.error.as_deref()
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

    fn start_scan(&mut self, workspace: &WorkspaceSession, debounced: bool) {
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

    fn cancel_active_doc_scan(&mut self) {
        self.active_scan_generation = self.active_scan_generation.wrapping_add(1);
        if let Some(cancel) = self.active_scan_cancel.take() {
            cancel.cancel();
        }
        self.active_scan.cancel();
    }

    fn schedule_active_doc_scan(&mut self, id: DocumentId, workspace: &WorkspaceSession) {
        self.cancel_active_doc_scan();
        let Some(snapshot) = workspace.analysis_snapshot(id) else {
            return;
        };
        let lint = workspace.lint_config().clone();
        let cancel = ScanCancel::new();
        let generation = self.active_scan_generation;
        self.active_scan_cancel = Some(cancel.clone());
        self.active_scan.request(
            (generation, id, snapshot, lint, cancel),
            |(generation, document, snapshot, lint, cancel)| {
                let res = snapshot.check_cancellable(&lint, &cancel)?;
                let mut diagnostics = res.diagnostics.as_slice().to_vec();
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
                    diagnostics,
                })
            },
        );
    }

    /// Cancels any running or debounced workspace scan and discards its result.
    pub(crate) fn cancel_workspace_scan(&mut self) {
        self.invalidate_scan();
    }

    /// Polls finished background scans on the UI thread, guarding open-document revisions.
    /// Stale open-document revisions discard the report and reschedule a debounced scan.
    pub(crate) fn poll(&mut self, workspace: &WorkspaceSession) -> bool {
        let mut changed = false;
        if let Some(Some(outcome)) = self.active_scan.take()
            && outcome.generation == self.active_scan_generation
            && self.enabled
            && self.active_doc == Some(outcome.document)
            && workspace
                .document(outcome.document)
                .is_some_and(|doc| doc.revision() == outcome.revision)
        {
            self.active_scan_cancel = None;
            let same = self.active_revision == Some(outcome.revision)
                && self
                    .active_rows
                    .iter()
                    .map(|r| &r.diagnostic)
                    .eq(outcome.diagnostics.iter());
            if !same {
                self.active_rows = outcome
                    .diagnostics
                    .into_iter()
                    .map(|diagnostic| ProblemRow {
                        diagnostic,
                        revision: outcome.revision,
                    })
                    .collect();
                self.active_revision = Some(outcome.revision);
                self.error = None;
                changed = true;
            }
        }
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

    /// Builds a [`ProblemsAction::RevealRange`] for a workspace diagnostic row.
    #[must_use]
    pub(crate) fn reveal_workspace_row(
        &self,
        file_index: usize,
        diagnostic_index: usize,
    ) -> Option<ProblemsAction> {
        let file = self.workspace.as_ref()?.files.get(file_index)?;
        let diagnostic = file.diagnostics.as_slice().get(diagnostic_index)?;
        Some(ProblemsAction::RevealRange {
            path: file.path.as_str().to_owned(),
            range: diagnostic.span.clone(),
        })
    }

    /// Applies one revision-guarded QuickFix to the focused document in `workspace`,
    /// verifying that the originating `(doc_id, pane_id)` is still open and editable.
    pub(crate) fn apply_active_quickfix_in_pane(
        &mut self,
        workspace: &mut WorkspaceSession,
        doc_id: DocumentId,
        pane_id: pica_editor::PaneId,
        row_index: usize,
        action_index: usize,
    ) -> Result<(Revision, BufferOffset), QuickFixError> {
        if self.active_doc != Some(doc_id) {
            return Err(QuickFixError::NoDocument);
        }
        let lint = workspace.lint_config().clone();
        let document = workspace
            .document_mut(doc_id)
            .ok_or(QuickFixError::NoDocument)?;
        let pane = document
            .pane(pane_id)
            .ok_or(QuickFixError::ActionUnavailable)?;
        if pane.projection().is_read_only() {
            let err = QuickFixError::ReadOnly;
            self.error = Some(err.to_string());
            return Err(err);
        }
        let result = self.apply_active_quickfix_with_pane(
            document,
            Some(pane_id),
            &lint,
            row_index,
            action_index,
        );
        self.recompute_active(workspace);
        result
    }

    /// Applies one revision-guarded QuickFix to the focused document in `workspace`.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn apply_active_quickfix_in(
        &mut self,
        workspace: &mut WorkspaceSession,
        row_index: usize,
        action_index: usize,
    ) -> Result<(Revision, BufferOffset), QuickFixError> {
        let doc_id = self.active_doc.ok_or(QuickFixError::NoDocument)?;
        let lint = workspace.lint_config().clone();
        let document = workspace
            .document_mut(doc_id)
            .ok_or(QuickFixError::NoDocument)?;
        let result =
            self.apply_active_quickfix_with_pane(document, None, &lint, row_index, action_index);
        self.recompute_active(workspace);
        result
    }

    /// Applies one revision-guarded QuickFix directly to `document`.
    /// Rejects with [`QuickFixError::Stale`] if `document.revision()` moved.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn apply_active_quickfix(
        &mut self,
        document: &mut DocumentSession,
        lint_config: &LintConfig,
        row_index: usize,
        action_index: usize,
    ) -> Result<(Revision, BufferOffset), QuickFixError> {
        self.apply_active_quickfix_with_pane(document, None, lint_config, row_index, action_index)
    }

    fn apply_active_quickfix_with_pane(
        &mut self,
        document: &mut DocumentSession,
        pane_id: Option<pica_editor::PaneId>,
        lint_config: &LintConfig,
        row_index: usize,
        action_index: usize,
    ) -> Result<(Revision, BufferOffset), QuickFixError> {
        if !self.enabled {
            return Err(QuickFixError::ActionUnavailable);
        }
        if let Some(pid) = pane_id {
            let pane = document.pane(pid).ok_or(QuickFixError::ActionUnavailable)?;
            if pane.projection().is_read_only() {
                let err = QuickFixError::ReadOnly;
                self.error = Some(err.to_string());
                return Err(err);
            }
        }
        let row = self
            .active_rows
            .get(row_index)
            .cloned()
            .ok_or(QuickFixError::ActionUnavailable)?;
        let prepared = match prepare_quickfix(document, lint_config, &row, action_index) {
            Ok(p) => p,
            Err(error) => {
                self.error = Some(error.to_string());
                return Err(error);
            }
        };
        let tx = prepared
            .transaction
            .with_undo_policy(pica_buffer::UndoPolicy::Boundary);
        let committed = document
            .commit(
                pane_id,
                &tx,
                Some(prepared.revision),
                crate::state::monotonic_now_timestamp(),
            )
            .map_err(QuickFixError::from)?;
        document.break_undo_step();
        self.error = None;
        Ok((
            committed.revision,
            prepared.target.min(document.text().end()),
        ))
    }

    /// Applies all preferred active-document lint fixes as one atomic transaction.
    pub(crate) fn apply_active_lint_fixes(
        &mut self,
        document: &mut DocumentSession,
        lint_config: &LintConfig,
    ) -> Result<Revision, QuickFixError> {
        if !self.enabled {
            return Err(QuickFixError::ActionUnavailable);
        }
        let expected = self
            .active_revision
            .ok_or(QuickFixError::ActionUnavailable)?;
        let (transaction, revision) = match prepare_lint_fixes(document, lint_config, expected) {
            Ok(p) => p,
            Err(error) => {
                self.error = Some(error.to_string());
                return Err(error);
            }
        };
        let tx = transaction.with_undo_policy(pica_buffer::UndoPolicy::Boundary);
        let committed = document
            .commit(
                None,
                &tx,
                Some(revision),
                crate::state::monotonic_now_timestamp(),
            )
            .map_err(QuickFixError::from)?;
        document.break_undo_step();
        self.error = None;
        Ok(committed.revision)
    }

    /// Applies one current structured [`CodeAction`] to any scanned open or disk-only file.
    pub(crate) fn apply_workspace_quickfix(
        &mut self,
        file_index: usize,
        diagnostic_index: usize,
        action_index: usize,
        workspace: &mut WorkspaceSession,
    ) -> (
        Option<Result<WorkspaceFixOutcome, WorkspaceFixError>>,
        Vec<ProblemsAction>,
    ) {
        self.apply_workspace_quickfix_with_read_only(
            file_index,
            diagnostic_index,
            action_index,
            workspace,
            &BTreeSet::new(),
        )
    }

    fn apply_workspace_quickfix_with_read_only(
        &mut self,
        file_index: usize,
        diagnostic_index: usize,
        action_index: usize,
        workspace: &mut WorkspaceSession,
        read_only_docs: &BTreeSet<DocumentId>,
    ) -> (
        Option<Result<WorkspaceFixOutcome, WorkspaceFixError>>,
        Vec<ProblemsAction>,
    ) {
        if !self.enabled {
            return (None, Vec::new());
        }
        let Some(file) = self
            .workspace
            .as_ref()
            .and_then(|r| r.files.get(file_index))
            .cloned()
        else {
            return (None, Vec::new());
        };
        let Some(diagnostic) = file.diagnostics.as_slice().get(diagnostic_index).cloned() else {
            return (None, Vec::new());
        };
        let Some(action_kind) = diagnostic.fixes.get(action_index).map(|a| a.kind) else {
            return (None, Vec::new());
        };
        let path = file.path.clone();
        let open_id = file.document.or_else(|| workspace.find_open(&path));
        if open_id.is_some_and(|id| read_only_docs.contains(&id)) {
            let reason = tr("problems.quickfix_read_only");
            let msg = format!("{}: {reason}", path.as_str());
            self.error = Some(msg.clone());
            self.last_fix = Some(WorkspaceFixNotice {
                changed: 0,
                failed: 1,
                failures: vec![(path, reason)],
            });
            return (None, vec![ProblemsAction::Notice(msg)]);
        }
        let result = workspace.apply_workspace_quickfix(&file, &diagnostic, action_kind);
        self.last_fix = Some(WorkspaceFixNotice::one(&path, &result));
        let mut actions = Vec::new();
        match &result {
            Ok(outcome) => {
                self.error = None;
                actions.push(ProblemsAction::AppliedFix {
                    path: path.as_str().to_owned(),
                    document: outcome.document,
                });
                actions.push(ProblemsAction::RevealRange {
                    path: path.as_str().to_owned(),
                    range: outcome.target..outcome.target,
                });
            }
            Err(error) => {
                let msg = format!("{}: {error}", path.as_str());
                self.error = Some(msg.clone());
                actions.push(ProblemsAction::Notice(msg));
            }
        }
        self.recompute_active(workspace);
        self.scan_workspace(workspace);
        (Some(result), actions)
    }

    /// Applies all safe fixes to one scanned file independently.
    pub(crate) fn apply_workspace_file_fixes(
        &mut self,
        file_index: usize,
        workspace: &mut WorkspaceSession,
    ) -> (
        Option<Result<WorkspaceFixOutcome, WorkspaceFixError>>,
        Vec<ProblemsAction>,
    ) {
        self.apply_workspace_file_fixes_with_read_only(file_index, workspace, &BTreeSet::new())
    }

    fn apply_workspace_file_fixes_with_read_only(
        &mut self,
        file_index: usize,
        workspace: &mut WorkspaceSession,
        read_only_docs: &BTreeSet<DocumentId>,
    ) -> (
        Option<Result<WorkspaceFixOutcome, WorkspaceFixError>>,
        Vec<ProblemsAction>,
    ) {
        if !self.enabled {
            return (None, Vec::new());
        }
        let Some(file) = self
            .workspace
            .as_ref()
            .and_then(|r| r.files.get(file_index))
            .cloned()
        else {
            return (None, Vec::new());
        };
        let path = file.path.clone();
        let open_id = file.document.or_else(|| workspace.find_open(&path));
        if open_id.is_some_and(|id| read_only_docs.contains(&id)) {
            let reason = tr("problems.quickfix_read_only");
            let msg = format!("{}: {reason}", path.as_str());
            self.error = Some(msg.clone());
            self.last_fix = Some(WorkspaceFixNotice {
                changed: 0,
                failed: 1,
                failures: vec![(path, reason)],
            });
            return (None, vec![ProblemsAction::Notice(msg)]);
        }
        let result = workspace.apply_safe_workspace_fixes(&file);
        self.last_fix = Some(WorkspaceFixNotice::one(&path, &result));
        let mut actions = Vec::new();
        match &result {
            Ok(outcome) => {
                self.error = None;
                actions.push(ProblemsAction::AppliedFix {
                    path: path.as_str().to_owned(),
                    document: outcome.document,
                });
            }
            Err(error) => {
                let msg = format!("{}: {error}", path.as_str());
                self.error = Some(msg.clone());
                actions.push(ProblemsAction::Notice(msg));
            }
        }
        self.recompute_active(workspace);
        self.scan_workspace(workspace);
        (Some(result), actions)
    }

    /// Applies all safe fixes independently across every fixable scanned file ("Fix All Safe Issues").
    pub(crate) fn apply_all_safe_fixes(
        &mut self,
        workspace: &mut WorkspaceSession,
    ) -> (WorkspaceFixReport, Vec<ProblemsAction>) {
        self.apply_all_safe_fixes_with_read_only(workspace, &BTreeSet::new())
    }

    fn apply_all_safe_fixes_with_read_only(
        &mut self,
        workspace: &mut WorkspaceSession,
        read_only_docs: &BTreeSet<DocumentId>,
    ) -> (WorkspaceFixReport, Vec<ProblemsAction>) {
        if !self.enabled {
            return (WorkspaceFixReport::default(), Vec::new());
        }
        let files = self
            .workspace
            .as_ref()
            .map(|r| r.files.clone())
            .unwrap_or_default();
        let mut editable_files = Vec::with_capacity(files.len());
        let mut skipped_read_only = Vec::new();
        for file in files {
            let open_id = file.document.or_else(|| workspace.find_open(&file.path));
            if open_id.is_some_and(|id| read_only_docs.contains(&id)) {
                if safe_workspace_fix_edits(&file.diagnostics).is_ok() {
                    skipped_read_only.push(file.path);
                }
            } else {
                editable_files.push(file);
            }
        }
        let report = workspace.apply_safe_workspace_fixes_report(&editable_files);
        let mut notice = WorkspaceFixNotice::from_report(&report);
        let ro_reason = tr("problems.quickfix_read_only");
        for path in skipped_read_only {
            notice.failed += 1;
            notice.failures.push((path, ro_reason.clone()));
        }
        let mut actions: Vec<ProblemsAction> = report
            .files
            .iter()
            .filter_map(|f| {
                f.result
                    .as_ref()
                    .ok()
                    .map(|outcome| ProblemsAction::AppliedFix {
                        path: f.path.as_str().to_owned(),
                        document: outcome.document,
                    })
            })
            .collect();
        if !report.files.is_empty() || notice.failed > 0 {
            actions.push(ProblemsAction::Notice(notice.summary_text()));
            self.error = notice
                .failures
                .first()
                .map(|(p, e)| format!("{}: {e}", p.as_str()));
            self.last_fix = Some(notice);
            self.recompute_active(workspace);
            self.scan_workspace(workspace);
        }
        (report, actions)
    }

    /// Executes a UI [`ProblemsCommand`] and returns any resulting host [`ProblemsAction`]s.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn handle_command(
        &mut self,
        command: ProblemsCommand,
        workspace: &mut WorkspaceSession,
    ) -> Vec<ProblemsAction> {
        self.handle_command_with_read_only(command, workspace, &BTreeSet::new())
    }

    /// Executes a UI [`ProblemsCommand`] while refusing QuickFix mutations on any open
    /// document currently locked in read-only mode (`read_only_docs`).
    pub(crate) fn handle_command_with_read_only(
        &mut self,
        command: ProblemsCommand,
        workspace: &mut WorkspaceSession,
        read_only_docs: &BTreeSet<DocumentId>,
    ) -> Vec<ProblemsAction> {
        match command {
            ProblemsCommand::SetFilter(filter) => {
                self.set_filter(filter);
                Vec::new()
            }
            ProblemsCommand::ScanWorkspace => {
                self.scan_workspace(workspace);
                Vec::new()
            }
            ProblemsCommand::CancelScan => {
                self.cancel_workspace_scan();
                Vec::new()
            }
            ProblemsCommand::ToggleExpanded {
                file_index,
                diagnostic_index,
            } => {
                self.toggle_workspace_row(file_index, diagnostic_index);
                Vec::new()
            }
            ProblemsCommand::Reveal {
                file_index,
                diagnostic_index,
            } => self
                .reveal_workspace_row(file_index, diagnostic_index)
                .into_iter()
                .collect(),
            ProblemsCommand::ApplyQuickFix {
                file_index,
                diagnostic_index,
                action_index,
            } => {
                self.apply_workspace_quickfix_with_read_only(
                    file_index,
                    diagnostic_index,
                    action_index,
                    workspace,
                    read_only_docs,
                )
                .1
            }
            ProblemsCommand::ApplyFileSafeFixes { file_index } => {
                self.apply_workspace_file_fixes_with_read_only(
                    file_index,
                    workspace,
                    read_only_docs,
                )
                .1
            }
            ProblemsCommand::ApplyAllSafeFixes => {
                self.apply_all_safe_fixes_with_read_only(workspace, read_only_docs)
                    .1
            }
            ProblemsCommand::DismissFixNotice => {
                self.dismiss_fix_notice();
                Vec::new()
            }
        }
    }

    fn invalidate_scan(&mut self) {
        if let Some(cancel) = self.scan_cancel.take() {
            cancel.cancel();
        }
        self.debounced_scan.cancel();
        self.immediate_scan.cancel();
        self.scan_generation = self.scan_generation.wrapping_add(1);
    }

    fn apply_workspace_report(&mut self, report: WorkspaceDiagnosticReport) {
        let mut counts = ProblemCounts {
            fixable_files: report.fixable_file_count(),
            ..ProblemCounts::default()
        };
        for file in &report.files {
            for d in file.diagnostics.iter() {
                counts.total += 1;
                match d.severity {
                    DiagnosticSeverity::Error => counts.errors += 1,
                    DiagnosticSeverity::Warning => counts.warnings += 1,
                    DiagnosticSeverity::Info => counts.info += 1,
                }
                if !d.fixes.is_empty() {
                    counts.fixable += 1;
                }
            }
        }
        self.counts = counts;
        self.expanded.retain(|key| {
            report.files.iter().any(|f| {
                f.path == key.path
                    && f.diagnostics
                        .iter()
                        .any(|d| WorkspaceProblemKey::of(&f.path, d) == *key)
            })
        });
        self.workspace = Some(report);
        self.report_generation = self.report_generation.wrapping_add(1);
        self.rebuild_display_rows();
    }

    fn rebuild_display_rows(&mut self) {
        self.display_rows.clear();
        let report_gen = self.report_generation;
        if let Some(report) = &self.workspace {
            for (file_index, file) in report.files.iter().enumerate() {
                let visible: Vec<usize> = file
                    .diagnostics
                    .iter()
                    .enumerate()
                    .filter_map(|(i, d)| self.filter.admits(d).then_some(i))
                    .collect();
                if visible.is_empty() {
                    continue;
                }
                let safe_edit_count =
                    safe_workspace_fix_edits(&file.diagnostics).map_or(0, |e| e.len());
                self.display_rows.push(DisplayRow {
                    key: format!("file:{report_gen}:{}", file.path.as_str()),
                    kind: DisplayRowKind::FileHeader {
                        file_index,
                        path: file.path.clone(),
                        visible_count: visible.len(),
                        total_count: file.diagnostics.len(),
                        has_safe_fixes: file.has_safe_fixes(),
                        safe_edit_count,
                    },
                });
                for diagnostic_index in visible {
                    if let Some(d) = file.diagnostics.as_slice().get(diagnostic_index) {
                        let expanded = self
                            .expanded
                            .contains(&WorkspaceProblemKey::of(&file.path, d));
                        self.display_rows.push(DisplayRow {
                            key: format!(
                                "diag:{report_gen}:{}:{}:{}:{}:{diagnostic_index}",
                                file.path.as_str(),
                                d.code.as_str(),
                                d.span.start.get(),
                                d.span.end.get(),
                            ),
                            kind: DisplayRowKind::Diagnostic {
                                file_index,
                                diagnostic_index,
                                diagnostic: d.clone(),
                                expanded,
                            },
                        });
                    }
                }
            }
            if !report.skipped.is_empty() {
                self.display_rows.push(DisplayRow {
                    key: format!("skipped-header:{report_gen}"),
                    kind: DisplayRowKind::SkippedHeader {
                        count: report.skipped.len(),
                    },
                });
                for path in &report.skipped {
                    self.display_rows.push(DisplayRow {
                        key: format!("skipped:{report_gen}:{}", path.as_str()),
                        kind: DisplayRowKind::SkippedFile { path: path.clone() },
                    });
                }
            }
        }
        self.rows_version = self.rows_version.wrapping_add(1);
    }
}

/// Builds the Rune-native Workspace Problems main-pane page.
pub(crate) fn view<S: 'static>(
    state: &S,
    theme: WorkbenchTheme,
    get: impl Fn(&S) -> &ProblemsState + Clone + 'static,
    on_command: impl Fn(&mut S, ProblemsCommand, &mut Tx) + Clone + 'static,
) -> El {
    let kit = Rc::new(theme.kit());
    let panel = get(state);
    let counts = panel.counts();
    let scanning = panel.is_scanning();
    let visible_count = panel
        .display_rows
        .iter()
        .filter(|r| matches!(r.kind, DisplayRowKind::Diagnostic { .. }))
        .count();
    let count_var = if counts.errors > 0 {
        BadgeVariant::Danger
    } else if counts.total > 0 {
        BadgeVariant::Warning
    } else {
        BadgeVariant::Neutral
    };

    let (scan_cmd, cancel_cmd, fix_all_cmd, filter_cmd) = (
        on_command.clone(),
        on_command.clone(),
        on_command.clone(),
        on_command.clone(),
    );

    let mut scan_btn = Button::new(tr("problems.scan"))
        .variant(if scanning {
            ButtonVariant::Loading
        } else {
            ButtonVariant::Neutral
        })
        .control_size(ControlSize::Small)
        .disabled(scanning)
        .on_press_tx(move |s: &mut S, tx| scan_cmd(s, ProblemsCommand::ScanWorkspace, tx));
    if scanning {
        scan_btn = scan_btn.leading(Loader::new().size(12.0).color(theme.accent).build(&kit));
    }

    let mut actions_bar = row()
        .key("problems-actions")
        .flex_wrap()
        .items_center()
        .gap(8.0)
        .child(scan_btn.build(&kit).key("workspace-scan"));
    if scanning {
        actions_bar = actions_bar.child(
            Button::new(tr("problems.cancel_scan"))
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press_tx(move |s: &mut S, tx| cancel_cmd(s, ProblemsCommand::CancelScan, tx))
                .build(&kit)
                .key("workspace-cancel-scan"),
        );
    }
    actions_bar = actions_bar.child(
        Button::new(tr("problems.fix_safe_all"))
            .variant(ButtonVariant::Submit)
            .control_size(ControlSize::Small)
            .disabled(scanning || counts.fixable_files == 0)
            .on_press_tx(move |s: &mut S, tx| {
                fix_all_cmd(s, ProblemsCommand::ApplyAllSafeFixes, tx)
            })
            .build(&kit)
            .key("workspace-fix-all"),
    );

    let filter_labels = [
        tr("problems.filter_all"),
        tr("problems.filter_errors"),
        tr("problems.filter_fixable"),
    ];
    let filter_control = SegmentedControl::new(&filter_labels, Some(panel.filter().index()))
        .label(tr("problems.workspace_title"))
        .trailing(
            0,
            Badge::new(counts.total.to_string())
                .variant(BadgeVariant::Subtle)
                .mono()
                .build(&kit),
        )
        .trailing(
            1,
            Badge::new(counts.errors.to_string())
                .variant(if counts.errors > 0 {
                    BadgeVariant::Danger
                } else {
                    BadgeVariant::Subtle
                })
                .mono()
                .build(&kit),
        )
        .trailing(
            2,
            Badge::new(counts.fixable.to_string())
                .variant(if counts.fixable > 0 {
                    BadgeVariant::Accent
                } else {
                    BadgeVariant::Subtle
                })
                .mono()
                .build(&kit),
        )
        .fit()
        .on_pick(move |s: &mut S, idx, tx| {
            filter_cmd(
                s,
                ProblemsCommand::SetFilter(ProblemFilter::from_index(idx)),
                tx,
            )
        })
        .build(&kit)
        .key("problems-filter");

    let header = col()
        .key("problems-header")
        .w_full()
        .px(20.0)
        .py(16.0)
        .gap(10.0)
        .fill(theme.paper)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(
                    text(tr("problems.workspace_title"))
                        .font(TextStyle::new(18.0, 600.0).lh(24.0))
                        .color(theme.ink),
                )
                .child(
                    Badge::new(visible_count.to_string())
                        .variant(count_var)
                        .mono()
                        .build(&kit)
                        .key("problems-visible-count"),
                )
                .child(spacer())
                .child(filter_control),
        )
        .child(
            text(tr("problems.workspace_description"))
                .font(theme.detail)
                .color(theme.muted)
                .wrap_anywhere(),
        )
        .child(actions_bar);

    let mut page = col()
        .key(PROBLEMS_PAGE_KEY)
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .fill(theme.canvas)
        .child(header);

    if let Some(report) = panel.workspace_report() {
        let summary = i18n_text(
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
        );
        page = page.child(
            row()
                .key("problems-scan-summary")
                .w_full()
                .px(20.0)
                .py(8.0)
                .items_center()
                .fill(theme.canvas)
                .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule)
                .child(text(summary).font(theme.detail).color(theme.muted)),
        );
    }

    if let Some(notice) = panel.last_fix_notice() {
        page = page.child(render_fix_notice(notice, theme, &kit, on_command.clone()));
    }

    let body = if panel.workspace_report().is_none() {
        render_empty_state(
            "problems-scanning-empty",
            tr("problems.scanning"),
            tr("problems.scanning_description"),
            scanning,
            theme,
            &kit,
        )
    } else if panel.display_rows.is_empty() {
        let none = counts.total == 0;
        render_empty_state(
            "problems-no-rows",
            tr(if none {
                "problems.workspace_none"
            } else {
                "problems.no_filter_results"
            }),
            tr(if none {
                "problems.workspace_none_description"
            } else {
                "problems.no_filter_results_description"
            }),
            false,
            theme,
            &kit,
        )
    } else {
        let row_count = panel.display_rows.len();
        let rows_version = panel.rows_version;
        let sticky_headers: Vec<usize> = panel
            .display_rows
            .iter()
            .enumerate()
            .filter_map(|(i, r)| matches!(r.kind, DisplayRowKind::FileHeader { .. }).then_some(i))
            .collect();
        let (key_get, build_get, build_kit, build_cmd) =
            (get.clone(), get, Rc::clone(&kit), on_command);
        let list = col()
            .key(PROBLEMS_LIST_KEY)
            .role("list")
            .w_full()
            .growth(GrowthSpec::default())
            .virtual_rows(
                row_count,
                44.0,
                move |s: &S, idx| {
                    key_get(s)
                        .display_rows
                        .get(idx)
                        .map_or(Cow::Borrowed(""), |r| Cow::Borrowed(r.key.as_str()))
                },
                move |s: &S, idx| {
                    let st = build_get(s);
                    st.display_rows.get(idx).map_or_else(el, |r| {
                        render_display_row(
                            r,
                            st.is_scanning(),
                            theme,
                            &build_kit,
                            build_cmd.clone(),
                        )
                    })
                },
            )
            .virtual_rows_version(rows_version)
            .virtual_sticky_headers(sticky_headers);

        col()
            .key(PROBLEMS_SCROLL_KEY)
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .child(list)
            .scroll_bar(&kit)
    };

    page.child(body)
}

fn render_fix_notice<S: 'static>(
    notice: &WorkspaceFixNotice,
    theme: WorkbenchTheme,
    kit: &Kit,
    on_command: impl Fn(&mut S, ProblemsCommand, &mut Tx) + Clone + 'static,
) -> El {
    let tone = if notice.failed > 0 {
        theme.error
    } else {
        theme.saved
    };
    let mut box_el = col()
        .key("problems-fix-notice")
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
                .child(text(notice.summary_text()).font(theme.ui).color(tone))
                .child(
                    Button::new(tr("components.close"))
                        .variant(ButtonVariant::GhostMuted)
                        .control_size(ControlSize::Small)
                        .on_press_tx(move |s: &mut S, tx| {
                            on_command(s, ProblemsCommand::DismissFixNotice, tx)
                        })
                        .build(kit)
                        .key("problems-dismiss-fix-notice"),
                ),
        );
    for (idx, (path, error)) in notice.failures.iter().enumerate() {
        box_el = box_el.child(
            text(format!("{}: {error}", path.as_str()))
                .key(format!("problems-fix-failure-{idx}"))
                .font(theme.detail)
                .color(theme.error)
                .wrap_anywhere(),
        );
    }
    box_el
}

fn render_empty_state(
    key: &'static str,
    title: String,
    description: String,
    loading: bool,
    theme: WorkbenchTheme,
    kit: &Kit,
) -> El {
    let mut box_el = col()
        .key(key)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .center()
        .px(24.0)
        .gap(8.0);
    if loading {
        box_el = box_el.child(Loader::new().size(20.0).color(theme.accent).build(kit));
    }
    box_el
        .child(
            text(title)
                .font(TextStyle::new(15.0, 560.0).lh(22.0))
                .color(theme.ink),
        )
        .child(
            text(description)
                .font(theme.detail)
                .color(theme.muted)
                .wrap_anywhere(),
        )
}

fn render_display_row<S: 'static>(
    display_row: &DisplayRow,
    scanning: bool,
    theme: WorkbenchTheme,
    kit: &Kit,
    on_command: impl Fn(&mut S, ProblemsCommand, &mut Tx) + Clone + 'static,
) -> El {
    match &display_row.kind {
        DisplayRowKind::FileHeader {
            file_index,
            path,
            visible_count,
            total_count,
            has_safe_fixes,
            safe_edit_count,
        } => {
            let file_index = *file_index;
            let count_label = if visible_count == total_count {
                visible_count.to_string()
            } else {
                format!("{visible_count}/{total_count}")
            };
            let mut header = row()
                .w_full()
                .px(20.0)
                .py(8.0)
                .items_center()
                .gap(8.0)
                .fill(theme.raised)
                .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule)
                .child(
                    text(path.as_str().to_owned())
                        .font(TextStyle::new(13.0, 600.0).lh(19.0))
                        .color(theme.ink)
                        .truncate()
                        .shrink(),
                )
                .child(
                    Badge::new(count_label)
                        .variant(BadgeVariant::Neutral)
                        .mono()
                        .build(kit),
                )
                .child(spacer());
            if *has_safe_fixes {
                let label = if *safe_edit_count > 1 {
                    format!("{} ({safe_edit_count})", tr("problems.fix_safe_file"))
                } else {
                    tr("problems.fix_safe_file")
                };
                header = header.child(
                    Button::new(label)
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .disabled(scanning)
                        .on_press_tx(move |s: &mut S, tx| {
                            on_command(s, ProblemsCommand::ApplyFileSafeFixes { file_index }, tx)
                        })
                        .build(kit)
                        .key(format!("workspace-fix-file-{file_index}")),
                );
            }
            header
        }
        DisplayRowKind::Diagnostic {
            file_index,
            diagnostic_index,
            diagnostic,
            expanded,
        } => render_diagnostic_row(
            *file_index,
            *diagnostic_index,
            diagnostic,
            *expanded,
            scanning,
            theme,
            kit,
            on_command,
        ),
        DisplayRowKind::SkippedHeader { count } => row()
            .w_full()
            .px(20.0)
            .py(10.0)
            .items_center()
            .gap(8.0)
            .fill(theme.warning.alpha(if theme.dark { 0.12 } else { 0.08 }))
            .border_sides([1.0, 0.0, 1.0, 0.0], theme.rule)
            .child(
                text(tr("problems.skipped_title"))
                    .font(theme.detail)
                    .color(theme.warning)
                    .wrap_anywhere()
                    .shrink(),
            )
            .child(
                Badge::new(count.to_string())
                    .variant(BadgeVariant::Warning)
                    .mono()
                    .build(kit),
            ),
        DisplayRowKind::SkippedFile { path } => row()
            .w_full()
            .px(28.0)
            .py(6.0)
            .fill(theme.paper)
            .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule)
            .child(
                text(path.as_str().to_owned())
                    .font(theme.detail)
                    .color(theme.muted)
                    .truncate(),
            ),
    }
}

#[allow(clippy::too_many_arguments)]
fn render_diagnostic_row<S: 'static>(
    file_index: usize,
    diagnostic_index: usize,
    diagnostic: &Diagnostic,
    expanded: bool,
    scanning: bool,
    theme: WorkbenchTheme,
    kit: &Kit,
    on_command: impl Fn(&mut S, ProblemsCommand, &mut Tx) + Clone + 'static,
) -> El {
    let (sev_label, sev_variant) = severity_badge(diagnostic.severity);
    let message = diagnostic_message(diagnostic);
    let (toggle_cmd, reveal_cmd) = (on_command.clone(), on_command.clone());

    let disclosure = el()
        .key(format!("problem-expand-{file_index}-{diagnostic_index}"))
        .role("button")
        .label(tr(if expanded {
            "problems.collapse_details"
        } else {
            "problems.expand_details"
        }))
        .size(22.0, 22.0)
        .center()
        .radius(4.0)
        .cursor(Cursor::Pointer)
        .hover_fill(theme.hover)
        .on_press_tx(move |s: &mut S, tx| {
            toggle_cmd(
                s,
                ProblemsCommand::ToggleExpanded {
                    file_index,
                    diagnostic_index,
                },
                tx,
            )
        })
        .child(
            text(if expanded { "▾" } else { "▸" })
                .font(theme.detail)
                .color(theme.muted),
        );

    let jump_area = row()
        .key(format!("problem-jump-{file_index}-{diagnostic_index}"))
        .role("button")
        .grow(1.0)
        .min_w(0.0)
        .items_center()
        .gap(8.0)
        .py(4.0)
        .px(4.0)
        .radius(4.0)
        .cursor(Cursor::Pointer)
        .hover_fill(theme.hover)
        .on_press_tx(move |s: &mut S, tx| {
            reveal_cmd(
                s,
                ProblemsCommand::Reveal {
                    file_index,
                    diagnostic_index,
                },
                tx,
            )
        })
        .child(
            Badge::new(sev_label.clone())
                .variant(sev_variant)
                .build(kit),
        )
        .child(
            text(message.clone())
                .font(theme.ui)
                .color(theme.ink)
                .truncate()
                .shrink(),
        )
        .child(
            Badge::new(diagnostic.code.as_str())
                .variant(BadgeVariant::Subtle)
                .mono()
                .build(kit),
        );

    let mut summary_row = row()
        .w_full()
        .px(16.0)
        .py(5.0)
        .items_center()
        .gap(6.0)
        .child(disclosure)
        .child(jump_area);
    if let Some((action_index, action)) = inline_quickfix(diagnostic) {
        let fix_cmd = on_command.clone();
        summary_row = summary_row.child(
            Button::new(fix_title(diagnostic, action))
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .disabled(scanning)
                .on_press_tx(move |s: &mut S, tx| {
                    fix_cmd(
                        s,
                        ProblemsCommand::ApplyQuickFix {
                            file_index,
                            diagnostic_index,
                            action_index,
                        },
                        tx,
                    )
                })
                .build(kit)
                .key(format!(
                    "problem-inline-fix-{file_index}-{diagnostic_index}"
                )),
        );
    }

    let mut container = col()
        .w_full()
        .fill(theme.paper)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule)
        .child(summary_row);
    if expanded {
        let rule_line = i18n_text(
            "problems.rule",
            &[
                ("code".to_owned(), diagnostic.code.as_str().to_owned()),
                ("severity".to_owned(), sev_label),
                ("start".to_owned(), diagnostic.span.start.get().to_string()),
                ("end".to_owned(), diagnostic.span.end.get().to_string()),
            ],
            &format!(
                "Rule: {} · bytes {}..{}",
                diagnostic.code.as_str(),
                diagnostic.span.start.get(),
                diagnostic.span.end.get()
            ),
        );
        let mut details = col()
            .key(format!("problem-details-{file_index}-{diagnostic_index}"))
            .w_full()
            .pl(44.0)
            .pr(20.0)
            .pb(12.0)
            .gap(6.0)
            .child(
                text(message)
                    .font(theme.detail)
                    .color(theme.ink)
                    .wrap_anywhere(),
            )
            .child(text(rule_line).font(theme.detail).color(theme.muted));
        for (i, (name, value)) in diagnostic.args.iter().enumerate() {
            details = details.child(
                text(format!("{name}: {value}"))
                    .key(format!("arg-{i}"))
                    .font(theme.detail)
                    .color(theme.muted),
            );
        }
        if !diagnostic.fixes.is_empty() {
            let mut fix_row = row().flex_wrap().items_center().gap(6.0);
            for (action_index, action) in diagnostic.fixes.iter().enumerate() {
                let cmd = on_command.clone();
                fix_row = fix_row.child(
                    Button::new(fix_title(diagnostic, action))
                        .variant(if action.is_preferred {
                            ButtonVariant::Neutral
                        } else {
                            ButtonVariant::Ghost
                        })
                        .control_size(ControlSize::Small)
                        .disabled(scanning)
                        .on_press_tx(move |s: &mut S, tx| {
                            cmd(
                                s,
                                ProblemsCommand::ApplyQuickFix {
                                    file_index,
                                    diagnostic_index,
                                    action_index,
                                },
                                tx,
                            )
                        })
                        .build(kit)
                        .key(format!(
                            "workspace-quickfix-{file_index}-{diagnostic_index}-{action_index}"
                        )),
                );
            }
            details = details.child(fix_row);
        }
        container = container.child(details);
    }
    container
}

fn inline_quickfix(diagnostic: &Diagnostic) -> Option<(usize, &CodeAction)> {
    diagnostic
        .fixes
        .iter()
        .enumerate()
        .find(|(_, a)| a.is_preferred)
        .or_else(|| diagnostic.fixes.first().map(|a| (0, a)))
}

fn severity_badge(severity: DiagnosticSeverity) -> (String, BadgeVariant) {
    match severity {
        DiagnosticSeverity::Error => (tr("problems.severity_error"), BadgeVariant::Danger),
        DiagnosticSeverity::Warning => (tr("problems.severity_warning"), BadgeVariant::Warning),
        DiagnosticSeverity::Info => (tr("problems.severity_info"), BadgeVariant::Subtle),
    }
}

/// Severity tint helper for status-bar and external badge consumers.
#[allow(dead_code)]
#[must_use]
pub(crate) fn severity_color(severity: DiagnosticSeverity, theme: WorkbenchTheme) -> Color {
    match severity {
        DiagnosticSeverity::Error => theme.error,
        DiagnosticSeverity::Warning => theme.warning,
        DiagnosticSeverity::Info => theme.info,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use std::fs;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use pica_buffer::TextEdit as BufferEdit;
    use pica_markdown::DialectFlags;
    use pica_workspace::WorkspaceConfig;
    use rune::{Cx, Env, Runtime};

    use super::*;

    fn workspace(files: &[(&str, &str)]) -> (tempfile::TempDir, WorkspaceSession) {
        let dir = tempfile::tempdir().expect("tempdir");
        for (rel, body) in files {
            let full = dir.path().join(rel);
            if let Some(parent) = full.parent() {
                fs::create_dir_all(parent).expect("mkdir");
            }
            fs::write(full, body).expect("write");
        }
        let session = WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).expect("open");
        (dir, session)
    }

    fn drain_scan(state: &mut ProblemsState, workspace: &WorkspaceSession) {
        for _ in 0..500 {
            if state.poll(workspace) && !state.is_scanning() {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("background workspace diagnostic scan did not finish in time");
    }

    #[test]
    fn filtering_and_counts_track_errors_warnings_and_fixable_diagnostics() {
        let (_dir, session) = workspace(&[
            ("broken.md", "# 标题 🙂\n\n```rust\nfn main() {}\n"),
            ("table.md", "| 名 🙂 | B |\n| --- | --- |\n| 值 |\n"),
            ("clean.md", "# Clean\n"),
        ]);

        let mut state = ProblemsState::new();
        state.scan_workspace_sync(&session);

        let counts = state.counts();
        assert!(counts.errors >= 1);
        assert!(counts.warnings >= 1);
        assert_eq!(counts.total, counts.errors + counts.warnings + counts.info);
        assert!(counts.fixable >= 2);
        assert_eq!(counts.fixable_files, 2);
        assert_eq!(state.badge_count(), counts.total);

        let all_rows = state.display_row_count();
        state.set_filter(ProblemFilter::Errors);
        assert_eq!(state.filter(), ProblemFilter::Errors);
        assert!(state.display_row_count() < all_rows);
        assert!(state.display_rows.iter().all(|row| match &row.kind {
            DisplayRowKind::Diagnostic { diagnostic, .. } =>
                diagnostic.severity == DiagnosticSeverity::Error,
            _ => true,
        }));

        state.set_filter(ProblemFilter::Fixable);
        assert!(state.display_rows.iter().all(|row| match &row.kind {
            DisplayRowKind::Diagnostic { diagnostic, .. } => !diagnostic.fixes.is_empty(),
            _ => true,
        }));

        state.set_enabled(false);
        assert_eq!(state.badge_count(), 0);
        assert!(state.workspace_report().is_none());
        assert_eq!(state.display_row_count(), 0);
    }

    #[test]
    fn active_quickfix_enforces_revision_freshness_and_preserves_cjk_emoji_crlf() {
        let source = "| 名 🙂 | B |\r\n| --- | --- |\r\n| 值 |\r\n";
        let mut doc =
            DocumentSession::from_bytes(source.as_bytes(), DialectFlags::pica()).expect("doc");
        let lint = LintConfig::default();

        let diags = diagnostics_with_lints(doc.syntax(), doc.text(), &lint);
        let row = ProblemRow {
            diagnostic: diags
                .iter()
                .find(|d| d.code == DiagnosticCode::Vmd104)
                .expect("VMD104")
                .clone(),
            revision: doc.revision(),
        };

        let mut state = ProblemsState::new();
        state.active_rows = vec![row.clone()];
        state.active_revision = Some(doc.revision());

        let (new_rev, _target) = state
            .apply_active_quickfix(&mut doc, &lint, 0, 0)
            .expect("fresh quickfix");
        assert_ne!(new_rev, row.revision);
        assert_eq!(
            doc.text().to_string(),
            "| 名 🙂 | B |\r\n| --- | --- |\r\n| 值 | |\r\n"
        );

        let err = state
            .apply_active_quickfix(&mut doc, &lint, 0, 0)
            .expect_err("stale row must be rejected");
        assert!(
            matches!(err, QuickFixError::Stale { expected, current } if expected == row.revision && current == new_rev)
        );

        let (_dir, mut ws) = workspace(&[("x.md", "# x\n")]);
        assert_eq!(
            state.apply_active_quickfix_in(&mut ws, 0, 0),
            Err(QuickFixError::NoDocument)
        );
    }

    #[test]
    fn single_and_batch_safe_quickfix_handle_open_disk_and_stale_files() {
        let (dir, mut session) = workspace(&[
            ("open.md", "甲🙂 \r\n\r\n```rust\r\nfn main() {}\r\n"),
            (
                "disk.md",
                "乙 \r\n\r\n| A | B |\r\n| --- | --- |\r\n| 值 |\r\n",
            ),
            ("stale.md", "丙 \n"),
        ]);
        let open_path = session.resolve("open.md").expect("resolve");
        let open_id = session.open_document(&open_path).expect("open");

        let mut state = ProblemsState::new();
        state.scan_workspace_sync(&session);
        assert_eq!(state.counts().fixable_files, 3);

        fs::write(dir.path().join("stale.md"), "changed externally \n").expect("write");

        let (report, actions) = state.apply_all_safe_fixes(&mut session);
        assert_eq!(report.changed_files(), 2);
        assert_eq!(report.failed_files(), 1);
        let notice = state.last_fix_notice().expect("fix notice");
        assert_eq!(notice.changed, 2);
        assert_eq!(notice.failed, 1);
        assert_eq!(notice.failures.len(), 1);
        assert_eq!(notice.failures[0].0.as_str(), "stale.md");
        assert!(actions.iter().any(|a| matches!(
            a,
            ProblemsAction::AppliedFix { path, document }
                if path == "open.md" && *document == Some(open_id)
        )));
        assert!(actions.iter().any(|a| matches!(
            a,
            ProblemsAction::AppliedFix { path, document }
                if path == "disk.md" && document.is_none()
        )));
        assert!(
            actions
                .iter()
                .any(|a| matches!(a, ProblemsAction::Notice(_)))
        );

        assert!(session.document(open_id).expect("open doc").is_dirty());
        assert_eq!(
            fs::read_to_string(dir.path().join("disk.md")).expect("disk"),
            "乙\r\n\r\n| A | B |\r\n| --- | --- |\r\n| 值 | |\r\n"
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("stale.md")).expect("stale"),
            "changed externally \n"
        );

        state.scan_workspace_sync(&session);
        let stale_idx = state
            .workspace_report()
            .expect("report")
            .files
            .iter()
            .position(|f| f.path.as_str() == "stale.md")
            .expect("stale.md");
        let (single_res, single_actions) =
            state.apply_workspace_quickfix(stale_idx, 0, 0, &mut session);
        assert!(matches!(single_res, Some(Ok(_))));
        assert!(
            single_actions.iter().any(
                |a| matches!(a, ProblemsAction::RevealRange { path, .. } if path == "stale.md")
            )
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("stale.md")).expect("fixed stale"),
            "changed externally\n"
        );
    }

    #[test]
    fn debounced_latest_scan_wakes_and_reschedules_on_stale_open_revision() {
        let (_dir, mut session) = workspace(&[("note.md", "```rust\nlet x = 1;\n")]);
        let path = session.resolve("note.md").expect("resolve");
        let id = session.open_document(&path).expect("open");

        let wakes = Arc::new(AtomicUsize::new(0));
        let mut state = ProblemsState::with_debounce(Duration::from_millis(15));
        state.install_waker({
            let wakes = Arc::clone(&wakes);
            Arc::new(move || {
                wakes.fetch_add(1, Ordering::SeqCst);
            })
        });

        state.set_active_document(Some(id), &session);
        assert_eq!(state.rebuilds(), 0);
        assert!(!state.is_scanning());

        state.set_visible(true, &session);
        assert_eq!(state.rebuilds(), 1);
        drain_scan(&mut state, &session);
        assert!(wakes.load(Ordering::SeqCst) >= 1);
        assert!(state.counts().errors >= 1);

        // Start a scan, wait for its worker result to land, then mutate the open doc BEFORE poll()
        // so poll() hits the open-document revision-freshness gate and reschedules cleanly.
        state.scan_workspace(&session);
        for _ in 0..400 {
            if !state.immediate_scan.is_pending() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let end = session.document(id).unwrap().text().end();
        session
            .document_mut(id)
            .unwrap()
            .commit(
                None,
                &Transaction::new(vec![BufferEdit::insert(end, "```\n")]),
                None,
                Timestamp::from_millis(1),
            )
            .expect("close fence");
        assert!(state.poll(&session));
        assert!(
            state.is_scanning(),
            "stale scan must trigger debounced rescan"
        );
        drain_scan(&mut state, &session);
        assert_eq!(state.counts().total, 0);
    }

    #[test]
    fn headless_rune_view_renders_virtual_rows_and_handles_commands() {
        struct Host {
            workspace: WorkspaceSession,
            problems: ProblemsState,
            actions: Vec<ProblemsAction>,
        }

        let (_dir, workspace) = workspace(&[
            ("a.md", "# 标题 🙂\n\n```rust\nlet x = 1;\n"),
            ("b.md", "| A | B |\n| --- | --- |\n| 1 |\n"),
        ]);
        let mut problems = ProblemsState::new();
        problems.scan_workspace_sync(&workspace);
        let host = Host {
            workspace,
            problems,
            actions: Vec::new(),
        };

        fn host_view(s: &Host, _cx: &mut Cx<Host>) -> El {
            view(
                s,
                WorkbenchTheme::new(false),
                |s: &Host| &s.problems,
                |s: &mut Host, cmd, _tx| {
                    let actions = s.problems.handle_command(cmd, &mut s.workspace);
                    s.actions.extend(actions);
                },
            )
        }

        let mut rt = Runtime::new(host, host_view, (960.0, 640.0), Env::new(false, 1.0));
        rt.frame(0.0);

        let paths: Vec<String> = rt.elements().into_iter().map(|e| e.path).collect();
        assert!(paths.iter().any(|p| p.contains(PROBLEMS_PAGE_KEY)));
        assert!(paths.iter().any(|p| p.contains(PROBLEMS_LIST_KEY)));
        assert!(paths.iter().any(|p| p.contains("problem-jump-0-0")));

        rt.try_click("problem-jump-0-0").expect("click diagnostic");
        rt.frame(0.016);
        assert!(
            matches!(rt.state.actions.first(), Some(ProblemsAction::RevealRange { path, .. }) if path == "a.md")
        );
    }

    #[test]
    fn issue_443_pane_scoped_quickfix_blocks_reading_pane_even_with_live_sibling() {
        let dir = tempfile::tempdir().expect("dir");
        let source = "# 标题 🙂\r\n\r\n```rust\r\nfn main() {}\r\n";
        fs::write(dir.path().join("fence.md"), source).expect("write");
        let mut ws = WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).expect("open");
        let path = ws.resolve("fence.md").expect("resolve");
        let doc_id = ws.open_document(&path).expect("open doc");

        let (live_pane, reading_pane) = {
            let doc = ws.document_mut(doc_id).expect("doc");
            let p_live = doc.attach_pane();
            doc.pane_mut(p_live)
                .expect("live pane")
                .set_projection(pica_editor::ProjectionPolicy::LiveWysiwyg);
            let p_read = doc.attach_pane();
            doc.pane_mut(p_read)
                .expect("reading pane")
                .set_projection(pica_editor::ProjectionPolicy::Reading);
            (p_live, p_read)
        };

        let mut problems = ProblemsState::new();
        problems.set_active_document(Some(doc_id), &ws);
        assert!(
            !problems.active_rows().is_empty(),
            "unclosed fence must produce a fixable diagnostic"
        );

        let before_rev = ws.document(doc_id).expect("doc").revision();
        let err = problems.apply_active_quickfix_in_pane(&mut ws, doc_id, reading_pane, 0, 0);
        assert_eq!(err, Err(QuickFixError::ReadOnly));
        let doc = ws.document(doc_id).expect("doc");
        assert_eq!(doc.text().to_string(), source);
        assert_eq!(doc.revision(), before_rev);
        assert!(!doc.can_undo());

        // Same QuickFix succeeds from the editable Live sibling pane.
        let (after_rev, _) = problems
            .apply_active_quickfix_in_pane(&mut ws, doc_id, live_pane, 0, 0)
            .expect("live pane quickfix");
        assert_ne!(after_rev, before_rev);
        assert!(
            ws.document(doc_id)
                .expect("doc")
                .text()
                .to_string()
                .contains("```\r\n")
        );
        assert!(ws.document(doc_id).expect("doc").can_undo());
    }

    #[test]
    fn issue_443_workspace_problems_command_skips_read_only_open_doc() {
        let dir = tempfile::tempdir().expect("dir");
        let open_src = "| 名 🙂 | B |\n| --- | --- |\n| 值 |\n";
        let disk_src = "| 甲 | 乙 |\n| --- | --- |\n| 1 |\n";
        fs::write(dir.path().join("open.md"), open_src).expect("write open");
        fs::write(dir.path().join("disk.md"), disk_src).expect("write disk");

        let mut ws = WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).expect("open");
        let open_path = ws.resolve("open.md").expect("resolve");
        let open_id = ws.open_document(&open_path).expect("open doc");
        let open_rev = ws.document(open_id).expect("doc").revision();

        let mut problems = ProblemsState::new();
        problems.scan_workspace(&ws);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while problems.workspace_report().is_none() && std::time::Instant::now() < deadline {
            problems.poll(&ws);
            std::thread::sleep(Duration::from_millis(5));
        }

        let open_file_idx = problems
            .workspace_report()
            .expect("report")
            .files
            .iter()
            .position(|f| f.path.as_str() == "open.md")
            .expect("open.md index");
        let locked: BTreeSet<DocumentId> = [open_id].into_iter().collect();

        // Single QuickFix against read-only open doc is refused.
        let actions = problems.handle_command_with_read_only(
            ProblemsCommand::ApplyQuickFix {
                file_index: open_file_idx,
                diagnostic_index: 0,
                action_index: 0,
            },
            &mut ws,
            &locked,
        );
        assert!(
            !actions
                .iter()
                .any(|a| matches!(a, ProblemsAction::AppliedFix { .. }))
        );
        assert!(
            actions
                .iter()
                .any(|a| matches!(a, ProblemsAction::Notice(_)))
        );
        assert_eq!(
            ws.document(open_id).expect("doc").text().to_string(),
            open_src
        );
        assert_eq!(ws.document(open_id).expect("doc").revision(), open_rev);
        assert!(!ws.document(open_id).expect("doc").can_undo());

        // ApplyAllSafeFixes skips read-only open.md while still fixing closed disk.md.
        let batch_actions = problems.handle_command_with_read_only(
            ProblemsCommand::ApplyAllSafeFixes,
            &mut ws,
            &locked,
        );
        assert!(batch_actions.iter().any(|a| matches!(
            a,
            ProblemsAction::AppliedFix { path, document } if path == "disk.md" && document.is_none()
        )));
        assert!(!batch_actions.iter().any(|a| matches!(
            a,
            ProblemsAction::AppliedFix { path, .. } if path == "open.md"
        )));
        assert_eq!(
            ws.document(open_id).expect("doc").text().to_string(),
            open_src
        );
        assert_eq!(ws.document(open_id).expect("doc").revision(), open_rev);
        assert_eq!(
            fs::read_to_string(dir.path().join("disk.md")).expect("disk"),
            "| 甲 | 乙 |\n| --- | --- |\n| 1 | |\n"
        );
    }
}
