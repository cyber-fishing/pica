use std::collections::BTreeSet;

use pica_buffer::{BufferOffset, Revision};
use pica_editor::DocumentSession;
use pica_markdown::{DiagnosticSeverity, LintConfig};
use pica_workspace::{
    DocumentId, WorkspaceDiagnosticReport, WorkspaceFixError, WorkspaceFixOutcome,
    WorkspaceFixReport, WorkspaceSession, safe_workspace_fix_edits,
};

use crate::i18n::tr;

use super::state::ProblemsState;
use super::types::{
    DisplayRow, DisplayRowKind, ProblemCounts, ProblemsAction, ProblemsCommand, QuickFixError,
    WorkspaceFixNotice, WorkspaceProblemKey, prepare_quickfix,
};

impl ProblemsState {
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
    #[cfg(test)]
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
    #[cfg(test)]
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

    /// Applies one current structured [`CodeAction`] to any scanned open or disk-only file.
    #[cfg(test)]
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
    #[cfg(test)]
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
    #[cfg(test)]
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

    pub(super) fn invalidate_scan(&mut self) {
        if let Some(cancel) = self.scan_cancel.take() {
            cancel.cancel();
        }
        self.debounced_scan.cancel();
        self.immediate_scan.cancel();
        self.scan_generation = self.scan_generation.wrapping_add(1);
    }

    pub(super) fn apply_workspace_report(&mut self, report: WorkspaceDiagnosticReport) {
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

    pub(super) fn rebuild_display_rows(&mut self) {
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
