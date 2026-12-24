use std::ops::Range;

use pica_buffer::{BufferOffset, Revision, Transaction};
use pica_editor::{DocumentSession, SessionError};
use pica_markdown::{
    Diagnostic, DiagnosticCode, DiagnosticSeverity, LintConfig, LintFixError,
    diagnostics_with_lints,
};
use pica_workspace::{
    DocumentId, WorkspaceDiagnosticReport, WorkspaceFixError, WorkspaceFixOutcome,
    WorkspaceFixReport, WorkspacePath,
};

use crate::i18n::tr_fmt;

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
        tr_fmt!("problems.fix_summary", changed => self.changed, failed => self.failed)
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
pub(super) struct WorkspaceProblemKey {
    pub(super) path: WorkspacePath,
    pub(super) code: DiagnosticCode,
    pub(super) start: BufferOffset,
    pub(super) end: BufferOffset,
}

impl WorkspaceProblemKey {
    pub(super) fn of(path: &WorkspacePath, d: &Diagnostic) -> Self {
        Self {
            path: path.clone(),
            code: d.code,
            start: d.span.start,
            end: d.span.end,
        }
    }
}

pub(super) struct PreparedFix {
    pub(super) transaction: Transaction,
    pub(super) revision: Revision,
    pub(super) target: BufferOffset,
}

/// Resolves a visible active-document row against the current CST. Edits are
/// always taken from the fresh diagnostic, never copied from a stale row.
pub(super) fn prepare_quickfix(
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

/// Top-level block threshold above which full active-document lint & resource
/// checks run asynchronously off the UI thread via `AnalysisSnapshot`.
pub(super) const ASYNC_ACTIVE_DIAG_THRESHOLD: usize = 64;

pub(super) struct ActiveDocDiagOutcome {
    pub(super) generation: u64,
    pub(super) document: DocumentId,
    pub(super) revision: Revision,
    pub(super) slow_only: bool,
    pub(super) diagnostics: Vec<Diagnostic>,
}

pub(super) struct ScanOutcome {
    pub(super) generation: u64,
    pub(super) report: WorkspaceDiagnosticReport,
}

#[derive(Clone, Debug)]
pub(super) struct DisplayRow {
    pub(super) key: String,
    pub(super) kind: DisplayRowKind,
}

#[derive(Clone, Debug)]
pub(super) enum DisplayRowKind {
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
