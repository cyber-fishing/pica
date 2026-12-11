//! Whole-workspace diagnostics and revision-guarded structured fixes.
//!
//! Scanning uses the same immutable [`WorkspaceSnapshot`] as workspace search:
//! open documents come from their in-memory Rope/CST and all other Markdown
//! files are read from disk. Applying a fix always recomputes diagnostics from
//! the current document; edits retained by a visible report row are never
//! blindly replayed against a newer revision.

use std::collections::BTreeSet;

use pica_buffer::{BufferOffset, Revision, Timestamp, Transaction};
use pica_editor::{DocumentSession, SessionError};
use pica_markdown::{
    CodeActionKind, Diagnostic, DiagnosticSet, LintConfig, LintFixError, preferred_diagnostic_edits,
};

use crate::error::WorkspaceError;
use crate::path::WorkspacePath;
use crate::recovery::RecoveryBase;
use crate::resources::AnalysisSnapshot;
use crate::scan::{ScanCancel, ScanProgress};
use crate::session::{DocumentId, WorkspaceSession};
use crate::snapshot::WorkspaceSnapshot;

/// Cooperative cancellation for one background diagnostics scan.
pub type WorkspaceDiagnosticsCancel = crate::ScanCancel;

/// An immutable whole-workspace diagnostics job. Capturing it performs no disk
/// traversal or I/O and clones only CoW document state.
#[derive(Clone, Debug)]
pub struct WorkspaceDiagnosticsSnapshot {
    workspace: WorkspaceSnapshot,
    lint: LintConfig,
}

/// One scanned Markdown file and the exact source identity of its diagnostics.
#[derive(Clone, Debug)]
pub struct WorkspaceDiagnosticFile {
    /// Workspace-relative path used by this scan.
    pub path: WorkspacePath,
    /// The shared open document, or `None` when this file was read from disk.
    pub document: Option<DocumentId>,
    /// Open-document revision, or the initial revision for a disk-only file.
    pub revision: Revision,
    /// Exact encoded content fingerprint, including a UTF-8 BOM when present.
    pub source: RecoveryBase,
    /// Structural, configured lint, embedded-language and local-resource diagnostics.
    pub diagnostics: DiagnosticSet,
}

impl WorkspaceDiagnosticFile {
    /// Whether this file has at least one action admitted by the stable batch
    /// policy. Individual non-preferred alternatives remain available on rows.
    #[must_use]
    pub fn has_safe_fixes(&self) -> bool {
        self.diagnostics.iter().any(|diagnostic| {
            diagnostic
                .fixes
                .iter()
                .any(|action| stable_batch_action(action.kind, action.is_preferred))
        })
    }
}

/// The result of one background workspace scan.
#[derive(Clone, Debug, Default)]
pub struct WorkspaceDiagnosticReport {
    /// Successfully read and parsed files in workspace path order, including
    /// clean files so hosts can report the actual scanned total.
    pub files: Vec<WorkspaceDiagnosticFile>,
    /// Listed Markdown files that could not be read or decoded as UTF-8.
    pub skipped: Vec<WorkspacePath>,
    /// Whether cancellation stopped the scan before every file was visited.
    pub cancelled: bool,
}

impl WorkspaceDiagnosticReport {
    /// Total diagnostics across every successfully scanned file.
    #[must_use]
    pub fn problem_count(&self) -> usize {
        self.files.iter().map(|file| file.diagnostics.len()).sum()
    }

    /// Files containing at least one diagnostic admitted for stable batch fix.
    #[must_use]
    pub fn fixable_file_count(&self) -> usize {
        self.files
            .iter()
            .filter(|file| file.has_safe_fixes())
            .count()
    }

    /// Whether every listed Markdown file was scanned.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        !self.cancelled && self.skipped.is_empty()
    }
}

impl WorkspaceSession {
    /// Captures the current open documents and validated lint configuration.
    /// Call [`WorkspaceDiagnosticsSnapshot::scan`] on a background executor.
    #[must_use]
    pub fn diagnostics_snapshot(&self) -> WorkspaceDiagnosticsSnapshot {
        WorkspaceDiagnosticsSnapshot {
            workspace: self.snapshot(),
            lint: self.lint_config().clone(),
        }
    }
}

impl WorkspaceDiagnosticsSnapshot {
    /// Scans every listed Markdown file. Open buffers win over disk bytes, and
    /// each resource check uses the same path/text/CST snapshot as local rules.
    #[must_use]
    pub fn scan(&self, cancel: &WorkspaceDiagnosticsCancel) -> WorkspaceDiagnosticReport {
        self.scan_with_progress(cancel, |_| {})
    }

    /// Checks the workspace with cancellation and actual file counts.
    #[must_use]
    pub fn scan_with_progress(
        &self,
        cancel: &WorkspaceDiagnosticsCancel,
        progress: impl FnMut(ScanProgress),
    ) -> WorkspaceDiagnosticReport {
        let mut files = Vec::new();
        let skipped = self
            .workspace
            .scan_with_progress(cancel, progress, |document| {
                if cancel.is_cancelled() {
                    return false;
                }
                let revision = document.revision.unwrap_or_default();
                let source = match &document.original_bytes {
                    Some(bytes) => RecoveryBase::of(bytes, None),
                    None => RecoveryBase::of(&document.metadata.encode(&document.text), None),
                };
                let syntax = document.syntax(self.workspace.config);
                let Some(report) = AnalysisSnapshot::from_parts(
                    self.workspace.root.clone(),
                    self.workspace.config,
                    document.path.clone(),
                    revision,
                    document.text.clone(),
                    syntax,
                )
                .check_cancellable(&self.lint, cancel) else {
                    return false;
                };
                let diagnostics = report.diagnostics;
                files.push(WorkspaceDiagnosticFile {
                    path: document.path,
                    document: document.id,
                    revision,
                    source,
                    diagnostics,
                });
                true
            });
        WorkspaceDiagnosticReport {
            files,
            skipped,
            cancelled: cancel.is_cancelled(),
        }
    }

    /// Recomputes safe edits against an immutable source for later guarded application.
    #[must_use]
    pub fn prepare_safe_fix(
        &self,
        expected: &WorkspaceDiagnosticFile,
        cancel: &ScanCancel,
    ) -> Option<Result<PreparedSafeFix, WorkspaceFixError>> {
        let Some(document) = self
            .workspace
            .document_at_cancellable(&expected.path, cancel)
        else {
            return (!cancel.is_cancelled()).then_some(Err(WorkspaceFixError::SourceChanged));
        };
        let revision = document.revision.unwrap_or_default();
        let source = document.original_bytes.as_ref().map_or_else(
            || {
                expected
                    .source
                    .same_content(&document.metadata.encode(&document.text))
            },
            |bytes| expected.source.same_content(bytes),
        );
        if revision != expected.revision
            || expected.document.is_some_and(|id| document.id != Some(id))
            || !source
        {
            return Some(Err(WorkspaceFixError::SourceChanged));
        }
        let syntax = document.syntax(self.workspace.config);
        let diagnostics = AnalysisSnapshot::from_parts(
            self.workspace.root.clone(),
            self.workspace.config,
            document.path,
            revision,
            document.text,
            syntax,
        )
        .check_cancellable(&self.lint, cancel)?
        .diagnostics;
        Some(
            safe_workspace_fix_edits(&diagnostics)
                .map_err(WorkspaceFixError::from)
                .and_then(|edits| {
                    if edits.is_empty() {
                        return Err(WorkspaceFixError::ActionUnavailable);
                    }
                    Ok(PreparedSafeFix {
                        path: expected.path.clone(),
                        source: expected.source,
                        revision,
                        document: expected.document,
                        config: self.workspace.config,
                        lint: self.lint.clone(),
                        prepared: PreparedWorkspaceFix {
                            transaction: Transaction::new(edits),
                            target: BufferOffset::ZERO,
                        },
                    })
                }),
        )
    }

    /// Re-reads disk-only sources at the end of a background Live job. Clean
    /// files need no foreground document/token publication, but a file changed
    /// after its scan must not be presented as a current clean result.
    #[must_use]
    pub fn stale_disk_sources(&self, report: &WorkspaceDiagnosticReport) -> Vec<WorkspacePath> {
        self.stale_disk_sources_cancellable(report, &ScanCancel::new())
    }

    /// Rechecks disk sources between files, stopping when cancelled.
    #[must_use]
    pub fn stale_disk_sources_cancellable(
        &self,
        report: &WorkspaceDiagnosticReport,
        cancel: &ScanCancel,
    ) -> Vec<WorkspacePath> {
        report
            .files
            .iter()
            .take_while(|_| !cancel.is_cancelled())
            .filter(|file| file.document.is_none())
            .filter(|file| {
                match self
                    .workspace
                    .document_at_cancellable(&file.path, cancel)
                    .and_then(|document| document.original_bytes)
                {
                    Some(bytes) => !file.source.same_content(&bytes),
                    None => true,
                }
            })
            .map(|file| file.path.clone())
            .collect()
    }
}

/// Why a guarded workspace fix was not applied.
#[derive(Debug, thiserror::Error)]
pub enum WorkspaceFixError {
    /// The open document identity, revision or exact source changed after scan.
    #[error("the document changed after the workspace scan; scan again before fixing")]
    SourceChanged,
    /// The requested diagnostic/action no longer exists in the current CST.
    #[error("the diagnostic or QuickFix is no longer available")]
    ActionUnavailable,
    /// Preferred edits overlap and cannot form one atomic per-file transaction.
    #[error(transparent)]
    Fix(#[from] LintFixError),
    /// The document transaction was rejected.
    #[error(transparent)]
    Session(#[from] SessionError),
    /// Sandbox, decoding, disk-base or atomic-save failure.
    #[error(transparent)]
    Workspace(#[from] WorkspaceError),
}

/// A successful per-file fix. Open documents remain shared and undoable;
/// disk-only documents are saved atomically and then closed again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkspaceFixOutcome {
    /// The changed open document, or `None` for a disk-only atomic write.
    pub document: Option<DocumentId>,
    /// Revision immediately after the per-file transaction.
    pub revision: Revision,
    /// Number of structured text edits in that transaction.
    pub edits: usize,
    /// A current buffer position a host may reveal after a single QuickFix.
    pub target: BufferOffset,
}

/// One independently attempted file in a batch.
#[derive(Debug)]
pub struct WorkspaceFixFileResult {
    /// The file this result belongs to.
    pub path: WorkspacePath,
    /// Success, or the isolated reason this file was not changed.
    pub result: Result<WorkspaceFixOutcome, WorkspaceFixError>,
}

/// A non-transactional multi-file batch with explicit per-file outcomes.
#[derive(Debug, Default)]
pub struct WorkspaceFixReport {
    /// One result per requested file, in request order.
    pub files: Vec<WorkspaceFixFileResult>,
}

impl WorkspaceFixReport {
    /// Successfully changed files.
    #[must_use]
    pub fn changed_files(&self) -> usize {
        self.files.iter().filter(|file| file.result.is_ok()).count()
    }

    /// Files skipped because their source, action, transaction or save failed.
    #[must_use]
    pub fn failed_files(&self) -> usize {
        self.files.len() - self.changed_files()
    }

    /// Open documents whose panes and diagnostics must be invalidated.
    #[must_use]
    pub fn changed_documents(&self) -> Vec<DocumentId> {
        self.files
            .iter()
            .filter_map(|file| {
                file.result
                    .as_ref()
                    .ok()
                    .and_then(|outcome| outcome.document)
            })
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }
}

impl WorkspaceSession {
    /// Applies every currently available stable preferred fix to one file as a
    /// single transaction. The report row supplies only expected identity: the
    /// action edits are recomputed from the current CST before commit.
    ///
    /// # Errors
    ///
    /// Returns a source/action/transaction error without changing the file, or
    /// an atomic-save error for a disk-only document. Open-document edits stay
    /// dirty and are not implicitly saved by this method.
    pub fn apply_safe_workspace_fixes(
        &mut self,
        expected: &WorkspaceDiagnosticFile,
    ) -> Result<WorkspaceFixOutcome, WorkspaceFixError> {
        self.apply_workspace_fix(expected, FixSelection::Safe)
    }

    /// Applies one exact current CodeAction to a scanned file. The diagnostic
    /// and action kind must still exist at the expected source/revision.
    ///
    /// # Errors
    ///
    /// Has the same per-file guarantees as
    /// [`WorkspaceSession::apply_safe_workspace_fixes`].
    pub fn apply_workspace_quickfix(
        &mut self,
        expected: &WorkspaceDiagnosticFile,
        diagnostic: &Diagnostic,
        action: CodeActionKind,
    ) -> Result<WorkspaceFixOutcome, WorkspaceFixError> {
        self.apply_workspace_fix(expected, FixSelection::One { diagnostic, action })
    }

    /// Attempts stable fixes independently for every file with a safe action.
    /// Earlier successes are not rolled back when a later file conflicts; the
    /// returned report makes that partial outcome explicit.
    #[must_use]
    pub fn apply_safe_workspace_fixes_report(
        &mut self,
        files: &[WorkspaceDiagnosticFile],
    ) -> WorkspaceFixReport {
        let files = files
            .iter()
            .filter(|file| file.has_safe_fixes())
            .map(|file| WorkspaceFixFileResult {
                path: file.path.clone(),
                result: self.apply_safe_workspace_fixes(file),
            })
            .collect();
        WorkspaceFixReport { files }
    }

    fn apply_workspace_fix(
        &mut self,
        expected: &WorkspaceDiagnosticFile,
        selection: FixSelection<'_>,
    ) -> Result<WorkspaceFixOutcome, WorkspaceFixError> {
        self.apply_workspace_fix_with(expected, |session, id| {
            session.prepare_fix(id, expected, &selection)
        })
    }

    /// Commits a background fix after checking the exact document source again.
    ///
    /// # Errors
    ///
    /// Returns the current source/revision, transaction or save failure.
    pub fn apply_prepared_safe_fix(
        &mut self,
        expected: &WorkspaceDiagnosticFile,
        plan: PreparedSafeFix,
    ) -> Result<WorkspaceFixOutcome, WorkspaceFixError> {
        if plan.path != expected.path
            || plan.source != expected.source
            || plan.revision != expected.revision
            || plan.document != expected.document
            || plan.config != *self.config()
            || &plan.lint != self.lint_config()
        {
            return Err(WorkspaceFixError::SourceChanged);
        }
        self.apply_workspace_fix_with(expected, |session, id| {
            validate_source(
                session
                    .document(id)
                    .ok_or(WorkspaceFixError::SourceChanged)?,
                expected,
            )?;
            Ok(plan.prepared)
        })
    }

    fn apply_workspace_fix_with(
        &mut self,
        expected: &WorkspaceDiagnosticFile,
        prepare: impl FnOnce(&Self, DocumentId) -> Result<PreparedWorkspaceFix, WorkspaceFixError>,
    ) -> Result<WorkspaceFixOutcome, WorkspaceFixError> {
        let open = match expected.document {
            Some(id) => {
                if self.document(id).is_none() {
                    return Err(WorkspaceFixError::SourceChanged);
                }
                Some(id)
            }
            None => self.find_open(&expected.path),
        };
        if let Some(id) = open {
            let prepared = prepare(self, id)?;
            return self.commit_prepared_fix(id, expected.revision, prepared, Some(id));
        }

        // A disk-only file is opened only for this operation. Saving checks the
        // original on-disk fingerprint again immediately before atomic replace.
        let id = self.open_document(&expected.path)?;
        let result = (|| {
            let prepared = prepare(self, id)?;
            let result = self.commit_prepared_fix(id, expected.revision, prepared, None)?;
            self.save_document(id)?;
            Ok(result)
        })();
        self.close_document(id);
        result
    }

    fn commit_prepared_fix(
        &mut self,
        id: DocumentId,
        revision: Revision,
        prepared: PreparedWorkspaceFix,
        kept_open: Option<DocumentId>,
    ) -> Result<WorkspaceFixOutcome, WorkspaceFixError> {
        let document = self
            .document_mut(id)
            .ok_or(WorkspaceFixError::SourceChanged)?;
        let committed = document.commit(
            None,
            &prepared.transaction,
            Some(revision),
            Timestamp::default(),
        )?;
        Ok(WorkspaceFixOutcome {
            document: kept_open,
            revision: committed.revision,
            edits: prepared.transaction.edits.len(),
            target: prepared.target.min(document.text().end()),
        })
    }

    /// Validates source identity before doing any work, then obtains edits only
    /// from a fresh diagnostic set. Commit repeats the revision gate.
    fn prepare_fix(
        &self,
        id: DocumentId,
        expected: &WorkspaceDiagnosticFile,
        selection: &FixSelection<'_>,
    ) -> Result<PreparedWorkspaceFix, WorkspaceFixError> {
        let document = self.document(id).ok_or(WorkspaceFixError::SourceChanged)?;
        validate_source(document, expected)?;
        let current = self.diagnostics_with_resources(id);
        let (edits, target) = match selection {
            FixSelection::Safe => (safe_workspace_fix_edits(&current)?, BufferOffset::ZERO),
            FixSelection::One { diagnostic, action } => {
                let current_diagnostic = current
                    .iter()
                    .find(|candidate| *candidate == *diagnostic)
                    .ok_or(WorkspaceFixError::ActionUnavailable)?;
                let action = current_diagnostic
                    .fixes
                    .iter()
                    .find(|candidate| candidate.kind == *action)
                    .ok_or(WorkspaceFixError::ActionUnavailable)?;
                (action.edits.clone(), current_diagnostic.span.start)
            }
        };
        if edits.is_empty() {
            return Err(WorkspaceFixError::ActionUnavailable);
        }
        Ok(PreparedWorkspaceFix {
            transaction: Transaction::new(edits),
            target,
        })
    }
}

/// A safe-fix transaction tied to the document and configuration it checked.
pub struct PreparedSafeFix {
    path: WorkspacePath,
    source: RecoveryBase,
    revision: Revision,
    document: Option<DocumentId>,
    config: crate::WorkspaceConfig,
    lint: LintConfig,
    prepared: PreparedWorkspaceFix,
}

struct PreparedWorkspaceFix {
    transaction: Transaction,
    target: BufferOffset,
}

fn validate_source(
    document: &DocumentSession,
    expected: &WorkspaceDiagnosticFile,
) -> Result<(), WorkspaceFixError> {
    if document.revision() != expected.revision
        || !expected.source.same_content(&document.to_bytes())
    {
        return Err(WorkspaceFixError::SourceChanged);
    }
    Ok(())
}

enum FixSelection<'a> {
    Safe,
    One {
        diagnostic: &'a Diagnostic,
        action: CodeActionKind,
    },
}

/// Current product policy for unattended-per-click batching. A newly added
/// action is excluded by default until its semantics are reviewed explicitly.
fn stable_batch_action(kind: CodeActionKind, preferred: bool) -> bool {
    preferred
        && matches!(
            kind,
            CodeActionKind::CloseFenceAtBreak
                | CodeActionKind::CloseFenceAtEnd
                | CodeActionKind::PadTableRow
                | CodeActionKind::RemoveTrailingWhitespace
                | CodeActionKind::NormalizeListMarker
                | CodeActionKind::CollapseBlankLines
                | CodeActionKind::EscapeInlineDelimiter
        )
}

/// Computes only the preferred, stable actions admitted for batch repair.
/// Callers must pass diagnostics freshly recomputed at their current revision.
///
/// # Errors
///
/// Returns an error when retained edits overlap incompatibly.
pub fn safe_workspace_fix_edits(
    set: &DiagnosticSet,
) -> Result<Vec<pica_buffer::TextEdit>, LintFixError> {
    let stable: DiagnosticSet = set
        .iter()
        .filter_map(|diagnostic| {
            let fixes = diagnostic
                .fixes
                .iter()
                .filter(|action| stable_batch_action(action.kind, action.is_preferred))
                .cloned()
                .collect::<Vec<_>>();
            if fixes.is_empty() {
                return None;
            }
            let mut diagnostic = diagnostic.clone();
            diagnostic.fixes = fixes;
            Some(diagnostic)
        })
        .collect();
    preferred_diagnostic_edits(&stable)
}

#[cfg(test)]
#[path = "diagnostics_tests.rs"]
mod tests;
