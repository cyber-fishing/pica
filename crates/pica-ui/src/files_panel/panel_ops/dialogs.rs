//! Create, Rename, IncompleteRename, Move-to-Folder, and Move-to-Trash modal workflows.

use pica_workspace::{EntryKind, WorkspacePath, WorkspaceSession};
use rune::TextEdit;

use super::mutations::collect_move_folders;
use crate::files_panel::{
    CreateDialogState, CreateKind, DeleteDialogState, FilesAction, FilesDialog, FilesNavMode,
    FilesPanel, MoveDialogState, RenameDialogState, create_error, join_name,
    markdown_extension_warning, move_refusal_message, path_error, rename_selection,
    validated_entry_name, validated_name,
};
use crate::i18n::tr;

impl FilesPanel {
    // ── Create dialog ────────────────────────────────────────────────────────

    /// Opens the Create modal dialog inside `directory` (`None` = root).
    pub(crate) fn start_create(&mut self, kind: CreateKind, directory: Option<WorkspacePath>) {
        self.close_menus();
        self.error = None;
        self.dialog_input = TextEdit::new("");
        self.dialog = Some(FilesDialog::Create(CreateDialogState {
            kind,
            directory,
            error: None,
        }));
    }

    /// Opens the Create modal dialog using the current tree selection or focused drill-down folder.
    pub(crate) fn start_create_in_selection(&mut self, kind: CreateKind) {
        self.start_create(kind, self.creation_directory());
    }

    pub(crate) fn creation_directory(&self) -> Option<WorkspacePath> {
        match (self.nav_mode, self.selected_kind) {
            (FilesNavMode::DrillDown, _) => self.focused_dir.clone(),
            (_, Some(EntryKind::Directory)) => self.selected.clone(),
            _ => self.selected.as_ref()?.parent(),
        }
    }

    /// Validates and creates the entry in the active Create dialog.
    pub(crate) fn confirm_create(&mut self, session: &mut WorkspaceSession) -> Vec<FilesAction> {
        let Some(FilesDialog::Create(create)) = self.dialog.clone() else {
            return Vec::new();
        };
        let validated = match validated_name(&self.dialog_input.text, create.kind) {
            Ok(name) => name,
            Err(key) => {
                self.set_dialog_error(Some(tr(key)));
                return Vec::new();
            }
        };
        let relative = join_name(create.directory.as_ref(), &validated);
        let created = session.resolve(&relative).and_then(|path| {
            match create.kind {
                CreateKind::MarkdownFile => session.create_file(&path, "", false)?,
                CreateKind::Directory => session.create_dir(&path)?,
            }
            Ok(path)
        });
        let path = match created {
            Ok(path) => path,
            Err(error) => {
                self.set_dialog_error(Some(create_error(create.kind, &error)));
                return Vec::new();
            }
        };
        if let Some(dir) = create.directory.as_ref() {
            self.tree.expand_with_ancestors(dir);
        }
        if create.kind == CreateKind::Directory {
            self.tree.expand(path.clone());
        }
        self.tree.refresh(session);
        if self.nav_mode == FilesNavMode::DrillDown {
            self.reload_scoped_entries(session);
        }
        self.selected = Some(path.clone());
        self.selected_kind = Some(match create.kind {
            CreateKind::Directory => EntryKind::Directory,
            CreateKind::MarkdownFile => EntryKind::Markdown,
        });
        self.close_dialog();
        self.error = None;
        self.sync_open_documents(session);
        self.rebuild_row_hidden(session);
        let mut actions = vec![FilesAction::FilesMutated];
        if create.kind == CreateKind::MarkdownFile {
            actions.push(FilesAction::OpenFile(path.as_str().to_owned()));
        }
        actions
    }

    // ── Rename & incomplete scan confirmation ────────────────────────────────

    /// Starts renaming the selected row, or the active document (`F2` target).
    pub(crate) fn start_rename_selected(&mut self) {
        let target = self.selected.clone().or_else(|| self.active.clone());
        if let Some(path) = target {
            self.start_rename(path);
        }
    }

    /// Opens the Rename modal dialog with the Markdown stem pre-selected.
    pub(crate) fn start_rename(&mut self, from: WorkspacePath) {
        self.close_menus();
        self.error = None;
        self.select_path(&from);
        let mut edit = TextEdit::new(from.file_name());
        let sel = rename_selection(&from);
        edit.anchor = sel.start;
        edit.focus = sel.end;
        self.dialog_input = edit;
        self.dialog = Some(FilesDialog::Rename(RenameDialogState {
            from,
            extension_approved: None,
            error: None,
        }));
    }

    /// Non-blocking extension-change warning for the active Rename dialog.
    #[must_use]
    pub(crate) fn rename_warning(&self) -> Option<String> {
        let FilesDialog::Rename(rename) = self.dialog.as_ref()? else {
            return None;
        };
        markdown_extension_warning(&rename.from, &self.dialog_input.text)
    }

    /// Validates and commits the Rename dialog, enforcing the two-step
    /// extension-change warning and workspace-wide Markdown reference rewrite.
    pub(crate) fn confirm_rename(&mut self, session: &mut WorkspaceSession) -> Vec<FilesAction> {
        let Some(FilesDialog::Rename(rename)) = self.dialog.clone() else {
            return Vec::new();
        };
        if self.dialog_input.text == rename.from.file_name() {
            self.close_dialog();
            return Vec::new();
        }
        let name = match validated_entry_name(&self.dialog_input.text) {
            Ok(valid) => valid.to_owned(),
            Err(key) => {
                self.set_dialog_error(Some(tr(key)));
                return Vec::new();
            }
        };
        if markdown_extension_warning(&rename.from, &name).is_some()
            && rename.extension_approved.as_deref() != Some(name.as_str())
        {
            if let Some(FilesDialog::Rename(state)) = self.dialog.as_mut() {
                state.extension_approved = Some(name);
                state.error = None;
            }
            return Vec::new();
        }
        let relative = join_name(rename.from.parent().as_ref(), &name);
        match self.relocate_entry(session, &rename.from, &relative, false) {
            Ok(actions) => {
                if !matches!(self.dialog, Some(FilesDialog::IncompleteRename(_))) {
                    self.close_dialog();
                }
                actions
            }
            Err(error) => {
                self.set_dialog_error(Some(path_error(
                    "files.rename_failed",
                    &rename.from,
                    &error,
                )));
                Vec::new()
            }
        }
    }

    /// Confirms the explicit Incomplete Scan dialog and proceeds with the
    /// rename using `RenameReferences::allow_incomplete`.
    pub(crate) fn confirm_incomplete_rename(
        &mut self,
        session: &mut WorkspaceSession,
    ) -> Vec<FilesAction> {
        let Some(FilesDialog::IncompleteRename(pending)) = self.dialog.take() else {
            return Vec::new();
        };
        self.dialog_input = TextEdit::new("");
        match self.relocate_entry(session, &pending.from, &pending.relative, true) {
            Ok(actions) => actions,
            Err(error) => {
                self.tree.refresh(session);
                if self.nav_mode == FilesNavMode::DrillDown {
                    self.reload_scoped_entries(session);
                }
                self.rebuild_row_hidden(session);
                let msg = path_error("files.move_failed", &pending.from, &error);
                self.error = Some(msg.clone());
                vec![FilesAction::ShowNotice(msg)]
            }
        }
    }

    // ── Move-to-Folder dialog ────────────────────────────────────────────────

    /// Opens the interactive Move-to-Folder modal picker for `from`.
    pub(crate) fn start_move_dialog(&mut self, from: WorkspacePath, session: &WorkspaceSession) {
        self.close_menus();
        self.error = None;
        self.select_path(&from);
        let options = collect_move_folders(session, self.tree.show_gitignored(), &from);
        let filtered: Vec<usize> = (0..options.len()).collect();
        let selected = filtered
            .iter()
            .position(|&idx| options[idx].refusal.is_none())
            .unwrap_or(0);
        self.dialog_input = TextEdit::new("");
        self.dialog = Some(FilesDialog::MoveToFolder(MoveDialogState {
            from,
            options,
            filtered,
            selected,
            error: None,
        }));
    }

    /// Re-filters destinations in the Move-to-Folder picker against `dialog_input`.
    pub(crate) fn update_move_filter(&mut self) {
        let Some(FilesDialog::MoveToFolder(state)) = self.dialog.as_mut() else {
            return;
        };
        let query = self.dialog_input.text.trim().to_lowercase();
        state.filtered = state
            .options
            .iter()
            .enumerate()
            .filter(|(_, opt)| query.is_empty() || opt.label.to_lowercase().contains(&query))
            .map(|(i, _)| i)
            .collect();
        state.selected = state
            .filtered
            .iter()
            .position(|&idx| state.options[idx].refusal.is_none())
            .unwrap_or(0);
        state.error = None;
    }

    /// Moves the Move-to-Folder picker selection up or down.
    pub(crate) fn step_move_selection(&mut self, delta: isize) {
        let Some(FilesDialog::MoveToFolder(state)) = self.dialog.as_mut() else {
            return;
        };
        if state.filtered.is_empty() {
            state.selected = 0;
            return;
        }
        let len = state.filtered.len() as isize;
        state.selected = (state.selected as isize + delta).rem_euclid(len) as usize;
        state.error = None;
    }

    /// Commits the highlighted destination in the Move-to-Folder picker.
    pub(crate) fn confirm_move_dialog(
        &mut self,
        session: &mut WorkspaceSession,
    ) -> Vec<FilesAction> {
        let Some(FilesDialog::MoveToFolder(state)) = self.dialog.clone() else {
            return Vec::new();
        };
        let Some(option) = state
            .filtered
            .get(state.selected)
            .and_then(|&idx| state.options.get(idx))
        else {
            return Vec::new();
        };
        if let Some(refusal) = option.refusal {
            self.set_dialog_error(Some(move_refusal_message(refusal)));
            return Vec::new();
        }
        self.close_dialog();
        self.move_entry(session, &state.from, option.target.as_ref())
    }

    // ── Move to Trash ────────────────────────────────────────────────────────

    /// Opens the Move-to-Trash confirmation dialog for `path`.
    pub(crate) fn start_delete(&mut self, path: WorkspacePath) {
        self.close_menus();
        self.error = None;
        self.dialog_input = TextEdit::new("");
        self.dialog = Some(FilesDialog::Delete(DeleteDialogState { path }));
    }

    /// Moves the confirmed entry to the system trash through `WorkspaceSession`.
    pub(crate) fn confirm_delete(&mut self, session: &mut WorkspaceSession) -> Vec<FilesAction> {
        let Some(FilesDialog::Delete(delete)) = self.dialog.clone() else {
            return Vec::new();
        };
        match session.delete(&delete.path) {
            Ok(()) => {
                if self
                    .selected
                    .as_ref()
                    .is_some_and(|sel| sel.rebase(&delete.path, &delete.path).is_some())
                {
                    self.selected = None;
                    self.selected_kind = None;
                }
                self.close_dialog();
                self.tree.refresh(session);
                self.note_titles.remove(delete.path.as_str());
                if self.nav_mode == FilesNavMode::DrillDown {
                    self.reload_scoped_entries(session);
                }
                self.reload_site_marks(session);
                self.sync_open_documents(session);
                self.rebuild_row_hidden(session);
                self.error = None;
                vec![FilesAction::FilesMutated]
            }
            Err(error) => {
                let msg = path_error("files.delete_failed", &delete.path, &error);
                self.close_dialog();
                self.error = Some(msg.clone());
                vec![FilesAction::ShowNotice(msg)]
            }
        }
    }

    // ── Live dialog validation ───────────────────────────────────────────────

    /// Live-validates the active Create/Rename/Move dialog after text changes.
    pub(crate) fn validate_active_dialog(&mut self, session: &WorkspaceSession) {
        match self.dialog.clone() {
            Some(FilesDialog::Create(create)) => {
                let err = validated_name(&self.dialog_input.text, create.kind)
                    .map_err(tr)
                    .and_then(|name| {
                        let rel = join_name(create.directory.as_ref(), &name);
                        session
                            .resolve(&rel)
                            .and_then(|p| session.check_create(&p))
                            .map_err(|e| create_error(create.kind, &e))
                    })
                    .err();
                self.set_dialog_error(err);
            }
            Some(FilesDialog::Rename(rename)) => {
                let err = if self.dialog_input.text == rename.from.file_name() {
                    None
                } else {
                    validated_entry_name(&self.dialog_input.text)
                        .map_err(tr)
                        .and_then(|name| {
                            let rel = join_name(rename.from.parent().as_ref(), name);
                            session
                                .resolve(&rel)
                                .and_then(|p| session.check_rename(&rename.from, &p))
                                .map_err(|e| path_error("files.rename_failed", &rename.from, &e))
                        })
                        .err()
                };
                if let Some(FilesDialog::Rename(state)) = self.dialog.as_mut() {
                    if state.extension_approved.as_deref() != Some(self.dialog_input.text.trim()) {
                        state.extension_approved = None;
                    }
                    state.error = err;
                }
            }
            Some(FilesDialog::MoveToFolder(_)) => self.update_move_filter(),
            _ => {}
        }
    }
}
