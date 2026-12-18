//! Filesystem mutation execution: move/relocate with reference rewrites, external imports,
//! website visibility toggling, and move-destination folder discovery.

use std::path::PathBuf;

use pica_workspace::{EntryKind, WorkspaceError, WorkspacePath, WorkspaceSession};
use rune::TextEdit;

use crate::files_panel::{
    FilesAction, FilesDialog, FilesNavMode, FilesPanel, IncompleteRenameState, MAX_MOVE_FOLDERS,
    MoveFolderOption, MoveRefusal, SiteReason, import_error, move_plan, move_refusal_message,
    path_error, skipped_import_notice,
};
use crate::i18n::{tr, tr_fmt};

impl FilesPanel {
    /// Moves `from` into `target` (`None` = workspace root), validating via
    /// [`move_plan`] and rewriting workspace-wide Markdown references.
    pub(crate) fn move_entry(
        &mut self,
        session: &mut WorkspaceSession,
        from: &WorkspacePath,
        target: Option<&WorkspacePath>,
    ) -> Vec<FilesAction> {
        self.drag_destination = None;
        self.hover_expand = None;
        let relative = match move_plan(from, target) {
            Ok(rel) => rel,
            Err(refusal) => return vec![FilesAction::ShowNotice(move_refusal_message(refusal))],
        };
        if let Some(dir) = target {
            self.tree.expand_with_ancestors(dir);
        }
        match self.relocate_entry(session, from, &relative, false) {
            Ok(actions) => actions,
            Err(error) => {
                self.tree.refresh(session);
                if self.nav_mode == FilesNavMode::DrillDown {
                    self.reload_scoped_entries(session);
                }
                self.rebuild_row_hidden(session);
                let msg = path_error("files.move_failed", from, &error);
                self.error = Some(msg.clone());
                vec![FilesAction::ShowNotice(msg)]
            }
        }
    }

    /// Imports external OS files/folders dropped onto `target` via `ImportPlan`.
    pub(crate) fn import_external(
        &mut self,
        session: &WorkspaceSession,
        sources: &[PathBuf],
        target: Option<&WorkspacePath>,
    ) -> Vec<FilesAction> {
        self.drag_destination = None;
        self.hover_expand = None;
        if sources.is_empty() {
            return Vec::new();
        }
        let outcome = session
            .plan_import(sources, target)
            .and_then(|plan| plan.run());
        if let Some(dir) = target {
            self.tree.expand_with_ancestors(dir);
        }
        self.tree.refresh(session);
        if self.nav_mode == FilesNavMode::DrillDown {
            self.reload_scoped_entries(session);
        }
        self.rebuild_row_hidden(session);
        match outcome {
            Ok(outcome) => {
                if let Some(first) = outcome.created.first() {
                    self.select_path(first);
                }
                self.error = None;
                let mut actions = vec![FilesAction::FilesMutated];
                if !outcome.skipped.is_empty() {
                    actions.push(FilesAction::ShowNotice(skipped_import_notice(
                        outcome.skipped.len(),
                    )));
                }
                actions
            }
            Err(WorkspaceError::Cancelled) => Vec::new(),
            Err(error) => {
                let msg = import_error(target, &error);
                self.error = Some(msg.clone());
                vec![FilesAction::ShowNotice(msg)]
            }
        }
    }

    /// Hides or shows `path` on the published website via `.pica-site.toml`.
    pub(crate) fn toggle_site_visibility(
        &mut self,
        session: &WorkspaceSession,
        path: &WorkspacePath,
        kind: EntryKind,
    ) -> Vec<FilesAction> {
        if !self.site_enabled || !matches!(kind, EntryKind::Markdown | EntryKind::Directory) {
            return Vec::new();
        }
        let reason = self.compute_site_reason(session, path, kind);
        if let Some(blocker) = reason.as_ref().and_then(SiteReason::blocker) {
            return vec![FilesAction::ShowNotice(blocker)];
        }
        let hide = reason.is_none();
        match session.set_site_hidden(path, kind == EntryKind::Directory, hide) {
            Ok(list) => {
                self.site.list = list;
                self.site.error = None;
                self.error = None;
                self.rebuild_row_hidden(session);
                vec![
                    FilesAction::ToggleSiteVisibility(path.as_str().to_owned()),
                    FilesAction::FilesMutated,
                ]
            }
            Err(error) => {
                let message = tr_fmt!("site_visibility.write_failed", message => error);
                self.error = Some(message.clone());
                vec![FilesAction::ShowNotice(message)]
            }
        }
    }

    pub(super) fn relocate_entry(
        &mut self,
        session: &mut WorkspaceSession,
        from: &WorkspacePath,
        relative: &str,
        allow_incomplete: bool,
    ) -> Result<Vec<FilesAction>, WorkspaceError> {
        let to = session.resolve(relative)?;
        session.check_rename(from, &to)?;
        let plan = session.plan_rename_references(from, &to)?;
        let plan = if allow_incomplete {
            plan.allow_incomplete()
        } else {
            plan
        };
        match session.apply_rename_references(plan) {
            Ok(changed_documents) => {
                self.tree.path_renamed(from, &to, session);
                self.note_titles.remove(from.as_str());
                self.note_titles.remove(to.as_str());
                if self.nav_mode == FilesNavMode::DrillDown {
                    if let Some(fd) = self.focused_dir.take() {
                        self.focused_dir = Some(fd.rebase(from, &to).unwrap_or(fd));
                    }
                    self.reload_scoped_entries(session);
                }
                self.selected = self
                    .selected
                    .take()
                    .map(|p| p.rebase(from, &to).unwrap_or(p));
                self.active = self.active.take().map(|p| p.rebase(from, &to).unwrap_or(p));
                self.select_path(&to);
                self.reload_site_marks(session);
                self.sync_open_documents(session);
                self.rebuild_row_hidden(session);
                self.error = None;
                Ok(vec![
                    FilesAction::Renamed {
                        from: from.as_str().to_owned(),
                        to: to.as_str().to_owned(),
                        changed_documents,
                    },
                    FilesAction::FilesMutated,
                ])
            }
            Err(WorkspaceError::IncompleteRenamePlan { skipped }) => {
                self.dialog_input = TextEdit::new("");
                self.dialog = Some(FilesDialog::IncompleteRename(IncompleteRenameState {
                    from: from.clone(),
                    relative: relative.to_owned(),
                    skipped,
                }));
                Ok(Vec::new())
            }
            Err(error) => Err(error),
        }
    }
}

pub(super) fn collect_move_folders(
    session: &WorkspaceSession,
    show_gitignored: bool,
    from: &WorkspacePath,
) -> Vec<MoveFolderOption> {
    let mut out = vec![MoveFolderOption {
        target: None,
        label: tr("files.workspace_root"),
        refusal: move_plan(from, None).err(),
    }];
    let mut stack: Vec<Option<WorkspacePath>> = vec![None];
    while let Some(dir) = stack.pop() {
        if out.len() >= MAX_MOVE_FOLDERS {
            break;
        }
        let Ok(entries) = session.list_dir_for_tree(dir.as_ref(), show_gitignored) else {
            continue;
        };
        let mut subdirs = Vec::new();
        for entry in entries {
            if entry.kind != EntryKind::Directory {
                continue;
            }
            let refusal = move_plan(from, Some(&entry.path)).err();
            let path = entry.path;
            out.push(MoveFolderOption {
                label: path.as_str().to_owned(),
                refusal,
                target: Some(path.clone()),
            });
            if !matches!(refusal, Some(MoveRefusal::Itself | MoveRefusal::Descendant))
                && out.len() < MAX_MOVE_FOLDERS
            {
                subdirs.push(Some(path));
            }
        }
        for sub in subdirs.into_iter().rev() {
            stack.push(sub);
        }
    }
    out
}
