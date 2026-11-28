//! The create, rename, delete and reveal flows of the Files panel.

use gpui::{App, Context, Entity, SharedString, Window};
use pica_workspace::{EntryKind, WorkspaceError, WorkspacePath};

use super::names::{
    create_error, join_name, markdown_extension_warning, rename_error, rename_selection,
    validated_entry_name, validated_name,
};
use super::{CreateKind, CreateState, FilesEvent, FilesPanel, RenameState};
use crate::components::{ConfirmDialog, PromptDecision, PromptDialog};
use crate::i18n;
use crate::model::WorkspaceModel;

impl FilesPanel {
    /// Starts renaming the selected row, or the active document when no row was
    /// selected explicitly. This is the F2 command target.
    pub fn rename_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self.selected.clone().or_else(|| {
            self.active
                .and_then(|doc| self.model.read(cx).session().document_path(doc))
                .cloned()
        });
        if let Some(path) = selected {
            self.start_rename(path, window, cx);
        }
    }

    /// Opens a window-level rename dialog with the original path, live
    /// workspace validation and a Markdown-stem selection (#34).
    pub fn start_rename(
        &mut self,
        from: WorkspacePath,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let original = from.file_name().to_owned();
        self.selected_kind = self
            .tree
            .rows()
            .iter()
            .find(|row| row.entry.path == from)
            .map(|row| row.entry.kind);
        self.selected = Some(from.clone());
        self.rename = Some(RenameState {
            from: from.clone(),
            extension_approved: None,
        });
        self.create = None;
        self.dialog_field = None;
        self.context_menu = None;
        self.error = None;

        let name = from.file_name().to_owned();
        let title = i18n::text(
            "files.rename_named",
            &[("name".to_owned(), name)],
            &format!("Rename {}", from.file_name()),
        );
        let files = cx.entity();
        let cancel_files = files.clone();
        let model = self.model.clone();
        let check_from = from.clone();
        let warning_from = from.clone();
        let prompt = PromptDialog::new(title)
            .description(from.to_string())
            .label(i18n::tr("files.name_label"))
            .placeholder(i18n::tr("files.name_placeholder"))
            .confirm_label(i18n::tr("files.confirm"))
            .value(original)
            .select(rename_selection(&from))
            .validate(move |name, cx| validate_rename_name(&model, &check_from, name, cx))
            .warning(move |name, _| markdown_extension_warning(&warning_from, name))
            .on_cancel(move |_, cx| {
                cancel_files.update(cx, |this, cx| this.cancel_rename(cx));
            });
        // Do not focus the panel here: F2 also works while Files is hidden.
        // The dialog restores the editor or other previous focus on close.
        let field = prompt.open_controlled(window, cx, move |name, window, cx| {
            files.update(cx, |this, cx| this.rename_named(name, window, cx))
        });
        self.dialog_field = Some(field);
        cx.notify();
    }

    /// Opens the create dialog in `directory`, or at the root when `None`.
    ///
    /// The dialog is modal: it traps focus, closes on Escape, Cancel or a
    /// click on the scrim, and hands focus back when it closes (#33). The
    /// name is validated as it is typed, through `WorkspaceSession`.
    pub fn start_create(
        &mut self,
        kind: CreateKind,
        directory: Option<WorkspacePath>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.create = Some(CreateState {
            kind,
            directory: directory.clone(),
        });
        self.rename = None;
        self.context_menu = None;
        self.error = None;
        let target = directory.as_ref().map_or_else(
            || i18n::tr("files.workspace_root").to_string(),
            |path| {
                format!(
                    "{} / {}",
                    i18n::tr("files.workspace_root"),
                    path.as_str().replace('/', " / ")
                )
            },
        );
        let title = i18n::text(
            "files.new_kind",
            &[("kind".to_owned(), kind.noun().to_string())],
            &format!("New {}", kind.noun()),
        );
        let files = cx.entity();
        let cancel_files = files.clone();
        // The dialog validates against the workspace directly: reading the
        // panel from inside its own update would panic (#33).
        let model = self.model.clone();
        let directory_for_check = directory.clone();
        let prompt = PromptDialog::new(title)
            .description(target)
            .label(i18n::tr("files.name_label"))
            .placeholder(i18n::tr("files.name_placeholder"))
            .confirm_label(i18n::tr("files.create"))
            .validate(move |name, cx| {
                validate_create_name(&model, kind, directory_for_check.as_ref(), name, cx)
            })
            .on_cancel(move |_, cx| {
                cancel_files.update(cx, |this, cx| this.cancel_create(cx));
            });
        // Cancelling must return to the tree even when a selected file had
        // focused its editor before the toolbar or menu action (#33).
        window.focus(&self.focus_handle, cx);
        let field = prompt.open(window, cx, move |name, window, cx| {
            files.update(cx, |this, cx| this.create_named(kind, name, window, cx))
        });
        self.dialog_field = Some(field);
        cx.notify();
    }

    /// Creates the entry the dialog validated, expands and selects it, and
    /// opens a Markdown file. `Err` keeps the dialog open with the message.
    fn create_named(
        &mut self,
        kind: CreateKind,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), SharedString> {
        let Some(create) = self.create.clone() else {
            return Ok(());
        };
        let name = validated_name(name, kind).map_err(i18n::tr)?;
        let relative = join_name(create.directory.as_ref(), &name);
        let result = self.model.update(cx, |model, _| {
            let session = model.session_mut();
            let path = session.resolve(&relative)?;
            match kind {
                CreateKind::MarkdownFile => session.create_file(&path, "", false)?,
                CreateKind::Directory => session.create_dir(&path)?,
            }
            Ok::<_, WorkspaceError>(path)
        });
        let path = result.map_err(|error| create_error(kind, &error))?;

        let mut parent = create.directory.clone();
        while let Some(directory) = parent {
            parent = directory.parent();
            self.tree.expand(directory);
        }
        if kind == CreateKind::Directory {
            self.tree.expand(path.clone());
        }
        self.tree.refresh(self.model.read(cx).session());
        self.selected = Some(path.clone());
        self.selected_kind = Some(match kind {
            CreateKind::Directory => EntryKind::Directory,
            CreateKind::MarkdownFile => EntryKind::Markdown,
        });
        self.create = None;
        self.dialog_field = None;
        self.context_menu = None;
        self.error = None;
        self.reveal(&path, cx);
        match kind {
            CreateKind::MarkdownFile => cx.emit(FilesEvent::OpenFile(path)),
            CreateKind::Directory => window.focus(&self.focus_handle, cx),
        }
        cx.notify();
        Ok(())
    }

    /// Scrolls the row of `path` into view.
    pub(super) fn reveal(&mut self, path: &WorkspacePath, cx: &mut Context<Self>) {
        if let Some(index) = self
            .tree
            .rows()
            .iter()
            .position(|row| &row.entry.path == path)
        {
            self.scroll_handle
                .scroll_to_item(index, gpui::ScrollStrategy::Center);
            cx.notify();
        }
    }

    /// Clears a dismissed create dialog. The dialog itself restores focus to
    /// the file tree after this callback (#33).
    fn cancel_create(&mut self, cx: &mut Context<Self>) {
        self.create = None;
        self.dialog_field = None;
        self.context_menu = None;
        self.error = None;
        cx.notify();
    }

    /// Clears a dismissed rename dialog without touching the file system.
    fn cancel_rename(&mut self, cx: &mut Context<Self>) {
        self.rename = None;
        self.dialog_field = None;
        self.context_menu = None;
        self.error = None;
        cx.notify();
    }

    /// Validates and performs the active rename through `WorkspaceSession`.
    /// An unchanged name closes immediately; a changed Markdown extension
    /// keeps the dialog open for one explicit second confirmation (#34).
    fn rename_named(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<PromptDecision, SharedString> {
        let Some(rename) = self.rename.clone() else {
            return Ok(PromptDecision::Close);
        };
        if text == rename.from.file_name() {
            self.cancel_rename(cx);
            return Ok(PromptDecision::Close);
        }
        let name = validated_entry_name(text).map_err(i18n::tr)?.to_owned();
        if markdown_extension_warning(&rename.from, &name).is_some()
            && rename.extension_approved.as_deref() != Some(name.as_str())
        {
            if let Some(rename) = &mut self.rename {
                rename.extension_approved = Some(name);
            }
            cx.notify();
            return Ok(PromptDecision::KeepOpen);
        }

        let relative = join_name(rename.from.parent().as_ref(), &name);
        let to = match self.relocate(&rename.from, &relative, false, cx) {
            Ok(to) => to,
            Err(WorkspaceError::IncompleteRenamePlan { skipped }) => {
                self.cancel_rename(cx);
                // The prompt closes when this handler returns; opening the
                // confirmation now would be closed with it.
                let (files, from) = (cx.entity(), rename.from.clone());
                window.defer(cx, move |window, cx| {
                    files.update(cx, |this, cx| {
                        this.confirm_incomplete_rename(&from, &relative, &skipped, window, cx);
                    });
                });
                return Ok(PromptDecision::Close);
            }
            Err(error) => return Err(rename_error(&rename.from, &error)),
        };
        self.rename = None;
        self.dialog_field = None;
        self.context_menu = None;
        self.error = None;
        cx.emit(FilesEvent::Renamed {
            from: rename.from.clone(),
            to,
        });
        cx.notify();
        Ok(PromptDecision::Close)
    }

    /// Asks before moving an entry to the system trash. No document is closed
    /// implicitly: the workspace refuses the operation if any open document is
    /// in the target's scope (#34).
    pub fn start_delete(
        &mut self,
        path: WorkspacePath,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.context_menu = None;
        self.error = None;
        let files = cx.entity();
        let title = i18n::text(
            "files.delete_named",
            &[("name".to_owned(), path.file_name().to_owned())],
            &format!("Move {} to Trash?", path.file_name()),
        );
        let message = i18n::text(
            "files.delete_confirm",
            &[("path".to_owned(), path.to_string())],
            &format!(
                "Move {path} to the system trash? Open documents inside it must be closed first."
            ),
        );
        window.focus(&self.focus_handle, cx);
        ConfirmDialog::new(title, message)
            .confirm_label(i18n::tr("files.delete"))
            .danger()
            .open(window, cx, move |_, cx| {
                files.update(cx, |this, cx| this.delete_named(&path, cx));
            });
        cx.notify();
    }

    /// Performs a confirmed deletion, preserving the entry and showing a
    /// readable error if the sandbox, open-document guard or trash rejects it.
    fn delete_named(&mut self, path: &WorkspacePath, cx: &mut Context<Self>) {
        let result = self
            .model
            .update(cx, |model, _| model.session_mut().delete(path));
        match result {
            Ok(()) => {
                if self
                    .selected
                    .as_ref()
                    .is_some_and(|selected| selected.rebase(path, path).is_some())
                {
                    self.selected = None;
                    self.selected_kind = None;
                }
                self.tree.refresh(self.model.read(cx).session());
                self.error = None;
            }
            Err(error) => {
                self.error = Some(i18n::text(
                    "files.delete_failed",
                    &[
                        ("path".to_owned(), path.to_string()),
                        ("error".to_owned(), error.to_string()),
                    ],
                    &format!("Cannot delete {path}: {error}"),
                ));
            }
        }
        cx.notify();
    }

    /// Reveals an entry (or its containing folder on Linux) in the platform
    /// file manager, after a fresh sandbox check.
    pub fn show_in_file_manager(&mut self, path: &WorkspacePath, cx: &mut Context<Self>) {
        let result = self
            .model
            .read(cx)
            .session()
            .sandboxed_real_path(path)
            .map_err(|error| error.to_string())
            .and_then(|real| reveal_in_file_manager(&real).map_err(|error| error.to_string()));
        self.error = result.err().map(|error| {
            i18n::text(
                "files.reveal_failed",
                &[
                    ("path".to_owned(), path.to_string()),
                    ("error".to_owned(), error.to_string()),
                ],
                &format!("Cannot show {path} in the file manager: {error}"),
            )
        });
        cx.notify();
    }
}

/// Validates a create name without touching the workspace: the extension
/// rule first, then `check_create` on the resolved target (#33).
fn validate_create_name(
    model: &Entity<WorkspaceModel>,
    kind: CreateKind,
    directory: Option<&WorkspacePath>,
    name: &str,
    cx: &App,
) -> Result<(), SharedString> {
    let name = validated_name(name, kind).map_err(i18n::tr)?;
    let relative = join_name(directory, &name);
    let session = model.read(cx);
    session
        .session()
        .resolve(&relative)
        .and_then(|path| session.session().check_create(&path))
        .map_err(|error| create_error(kind, &error))
}

/// Validates a rename without touching the workspace. The exact original name
/// is a valid no-op; every other value goes through `check_rename` (#34).
fn validate_rename_name(
    model: &Entity<WorkspaceModel>,
    from: &WorkspacePath,
    name: &str,
    cx: &App,
) -> Result<(), SharedString> {
    if name == from.file_name() {
        return Ok(());
    }
    let name = validated_entry_name(name).map_err(i18n::tr)?;
    let relative = join_name(from.parent().as_ref(), name);
    let session = model.read(cx);
    session
        .session()
        .resolve(&relative)
        .and_then(|path| session.session().check_rename(from, &path))
        .map_err(|error| rename_error(from, &error))
}

/// Reveals the sandboxed real path without invoking a shell.
#[cfg(target_os = "macos")]
fn reveal_in_file_manager(real: &std::path::Path) -> std::io::Result<()> {
    std::process::Command::new("open")
        .arg("-R")
        .arg(real)
        .spawn()
        .map(|_| ())
}

/// Reveals the sandboxed real path without invoking a shell.
#[cfg(target_os = "windows")]
fn reveal_in_file_manager(real: &std::path::Path) -> std::io::Result<()> {
    let mut select = std::ffi::OsString::from("/select,");
    select.push(real);
    std::process::Command::new("explorer")
        .arg(select)
        .spawn()
        .map(|_| ())
}

/// Linux and other Unix desktops open the selected directory itself, or the
/// containing directory of a file. `spawn` never waits on the file manager.
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn reveal_in_file_manager(real: &std::path::Path) -> std::io::Result<()> {
    let target = if real.is_dir() {
        real
    } else {
        real.parent().unwrap_or(real)
    };
    std::process::Command::new("xdg-open")
        .arg(target)
        .spawn()
        .map(|_| ())
}
