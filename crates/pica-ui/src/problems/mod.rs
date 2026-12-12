//! Workspace Problems page (`markdown_checks` plugin) for `pica-ui`.
//!
//! Runs whole-workspace Markdown diagnostics off the UI thread over an
//! immutable [`pica_workspace::WorkspaceDiagnosticsSnapshot`] via Rune's
//! [`rune::Latest`] latest-wins worker pool (250 ms debounced for edits,
//! immediate for explicit scans, cooperatively cancellable, and
//! revision-guarded on publish). Document text always stays in
//! `pica-buffer::Rope` / `DocumentSession`.

mod fixes;
mod state;
mod types;
mod view;
mod view_rows;

use std::time::Duration;

/// Debounce window before starting a background workspace rescan after edits.
pub(crate) const RESCAN_DEBOUNCE: Duration = Duration::from_millis(250);
/// Root element key for the Workspace Problems page.
pub(crate) const PROBLEMS_PAGE_KEY: &str = "workspace-problems-page";
/// Scroll viewport key for the virtualized diagnostics list.
pub(crate) const PROBLEMS_SCROLL_KEY: &str = "workspace-problems-scroll";
/// Virtual list key inside the Problems scroll viewport.
pub(crate) const PROBLEMS_LIST_KEY: &str = "workspace-problems-list";

#[allow(unused_imports)]
pub(crate) use self::state::ProblemsState;
#[allow(unused_imports)]
pub(crate) use self::types::{
    ProblemCounts, ProblemFilter, ProblemRow, ProblemsAction, ProblemsCommand, QuickFixError,
    WorkspaceFixNotice,
};
#[allow(unused_imports)]
pub(crate) use self::view::view;

#[cfg(test)]
#[allow(unused_imports)]
use {
    self::types::DisplayRowKind,
    crate::i18n::{diagnostic_message, fix_title, tr, tr_fmt},
    crate::theme::WorkbenchTheme,
    crate::ui_kit::button_base,
    pica_buffer::{BufferOffset, Revision, Timestamp, Transaction},
    pica_editor::{DocumentSession, SessionError},
    pica_markdown::{
        CodeAction, Diagnostic, DiagnosticCode, DiagnosticSeverity, LintConfig, LintFixError,
        diagnostics_with_lints,
    },
    pica_workbench::PanelGate,
    pica_workspace::{
        DocumentId, ScanCancel, WorkspaceDiagnosticReport, WorkspaceDiagnosticsCancel,
        WorkspaceFixError, WorkspaceFixOutcome, WorkspaceFixReport, WorkspacePath,
        WorkspaceSession, safe_workspace_fix_edits,
    },
    rune::{El, GrowthSpec, Latest, ScrollSpec, Tx, Waker, col, el, row, spacer, text},
    rune_kit::{
        Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Kit, Loader, ScrollBar as _,
        SegmentedControl,
    },
    std::borrow::Cow,
    std::collections::{BTreeSet, HashSet},
    std::ops::Range,
    std::rc::Rc,
};

#[cfg(test)]
#[path = "../problems_tests.rs"]
mod tests;
