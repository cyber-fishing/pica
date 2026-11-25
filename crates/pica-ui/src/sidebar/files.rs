//! The Files panel: a lazy, virtualised folder tree.

use std::collections::HashSet;

use gpui::{
    App, ClipboardItem, Context, Entity, EventEmitter, FocusHandle, InteractiveElement,
    IntoElement, ParentElement, Render, SharedString, Styled, Subscription, Window, div, px,
    uniform_list,
};
use pica_workspace::{
    DocumentId, EntryKind, TreeEntry, WorkspaceError, WorkspacePath, WorkspaceSession,
};

use crate::components::{
    ConfirmDialog, ContextMenuExt as _, Icon, ListRow, Menu, PromptDecision, PromptDialog,
    TextInput, icon_button, test_target,
};
use crate::i18n::{self, Locale};
use crate::model::WorkspaceModel;
use crate::shell::widgets::dirty_dot;
use crate::theme::Theme;

/// One visible row of the tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeRow {
    /// The directory entry shown.
    pub entry: TreeEntry,
    /// Nesting depth; top-level entries are 0.
    pub depth: usize,
    /// Whether a directory is expanded.
    pub expanded: bool,
}

/// The expansion state of the folder tree and its flattened rows. Directories
/// are listed only when expanded; the expansion set survives refreshes.
#[derive(Debug, Default)]
pub struct FileTree {
    expanded: HashSet<WorkspacePath>,
    rows: Vec<TreeRow>,
}

impl FileTree {
    /// An empty tree; call [`FileTree::refresh`] to fill it.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The visible rows in display order.
    #[must_use]
    pub fn rows(&self) -> &[TreeRow] {
        &self.rows
    }

    /// Whether `dir` is expanded.
    #[must_use]
    pub fn is_expanded(&self, dir: &WorkspacePath) -> bool {
        self.expanded.contains(dir)
    }

    /// Expands or collapses `dir` and rebuilds the rows.
    pub fn toggle(&mut self, dir: &WorkspacePath, session: &WorkspaceSession) {
        if !self.expanded.remove(dir) {
            self.expanded.insert(dir.clone());
        }
        self.refresh(session);
    }

    /// Collapses every directory and rebuilds the visible root rows. Hidden
    /// descendants do not retain expansion state for a later reveal.
    pub fn collapse_all(&mut self, session: &WorkspaceSession) {
        self.expanded.clear();
        self.refresh(session);
    }

    /// Re-reads the tree after renaming `from` to `to`, preserving expansion
    /// for the directory itself and all of its descendants.
    pub fn path_renamed(
        &mut self,
        from: &WorkspacePath,
        to: &WorkspacePath,
        session: &WorkspaceSession,
    ) {
        self.expanded = std::mem::take(&mut self.expanded)
            .into_iter()
            .map(|path| path.rebase(from, to).unwrap_or(path))
            .collect();
        self.refresh(session);
    }

    /// Re-reads the root and every expanded directory. A directory that can
    /// no longer be listed (deleted, replaced) drops out of the expansion set;
    /// one hidden under a collapsed parent keeps its state.
    pub fn refresh(&mut self, session: &WorkspaceSession) {
        let mut rows = Vec::new();
        self.collect(session, None, 0, &mut rows);
        self.expanded
            .retain(|dir| session.list_dir(Some(dir)).is_ok());
        self.rows = rows;
    }

    fn collect(
        &self,
        session: &WorkspaceSession,
        dir: Option<&WorkspacePath>,
        depth: usize,
        rows: &mut Vec<TreeRow>,
    ) {
        let Ok(entries) = session.list_dir(dir) else {
            return;
        };
        for entry in entries {
            let expanded =
                entry.kind == EntryKind::Directory && self.expanded.contains(&entry.path);
            let path = entry.path.clone();
            rows.push(TreeRow {
                entry,
                depth,
                expanded,
            });
            if expanded {
                self.collect(session, Some(&path), depth + 1, rows);
            }
        }
    }
}

/// What the Files panel announces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FilesEvent {
    /// The user clicked a Markdown file or created one.
    OpenFile(WorkspacePath),
    /// A file or directory was renamed; open documents inside it now go by
    /// paths under `to`.
    Renamed {
        /// The path before the rename.
        from: WorkspacePath,
        /// The path after the rename.
        to: WorkspacePath,
    },
}

/// The kind of entry a create form will make.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CreateKind {
    /// A Markdown file, with `.md` appended when no Markdown extension is given.
    MarkdownFile,
    /// A directory.
    Directory,
}

impl CreateKind {
    /// The kind's name in the current interface language.
    fn noun(self) -> SharedString {
        match self {
            Self::MarkdownFile => i18n::tr("files.markdown_file"),
            Self::Directory => i18n::tr("files.folder"),
        }
    }
}

#[derive(Clone, Debug)]
struct CreateState {
    kind: CreateKind,
    directory: Option<WorkspacePath>,
}

#[derive(Clone, Debug)]
struct RenameState {
    from: WorkspacePath,
    /// The exact changed-extension name approved by the first confirmation.
    extension_approved: Option<String>,
}

#[derive(Clone, Debug)]
struct ContextMenu {
    entry: Option<WorkspacePath>,
    directory: Option<WorkspacePath>,
}

/// The Files panel view.
pub struct FilesPanel {
    model: Entity<WorkspaceModel>,
    tree: FileTree,
    active: Option<DocumentId>,
    focus_handle: FocusHandle,
    /// The single field owned by whichever modal name dialog is active. Each
    /// prompt owns its own event subscription (#33/#34).
    dialog_field: Option<Entity<TextInput>>,
    create: Option<CreateState>,
    rename: Option<RenameState>,
    selected: Option<WorkspacePath>,
    /// The kind of the selected entry, so the toolbar can create in a
    /// selected directory without re-listing the tree (#33).
    selected_kind: Option<EntryKind>,
    context_menu: Option<ContextMenu>,
    error: Option<SharedString>,
    /// Scrolls the tree to a newly created entry (#33).
    scroll_handle: gpui::UniformListScrollHandle,
    _model_changed: Subscription,
    _locale: Subscription,
}

impl EventEmitter<FilesEvent> for FilesPanel {}

impl gpui::Focusable for FilesPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl FilesPanel {
    /// Creates the panel for a workspace and lists its root.
    pub fn new(model: Entity<WorkspaceModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let model_changed = cx.observe(&model, |_, _, cx| cx.notify());
        let mut tree = FileTree::new();
        tree.refresh(model.read(cx).session());
        let locale = cx.observe_global_in::<Locale>(window, |this, window, cx| {
            let placeholder = i18n::tr("files.name_placeholder");
            let label = i18n::tr("files.name_label");
            if let Some(field) = this.dialog_field.clone() {
                field.update(cx, |field, cx| {
                    field.set_placeholder(placeholder, window, cx);
                    field.set_aria_label(label, cx);
                });
            }
        });
        Self {
            model,
            tree,
            active: None,
            focus_handle: cx.focus_handle(),
            dialog_field: None,
            create: None,
            rename: None,
            selected: None,
            selected_kind: None,
            context_menu: None,
            error: None,
            scroll_handle: gpui::UniformListScrollHandle::new(),
            _model_changed: model_changed,
            _locale: locale,
        }
    }

    /// The rows currently shown.
    #[must_use]
    pub fn rows(&self) -> &[TreeRow] {
        self.tree.rows()
    }

    /// Whether a directory is currently expanded.
    #[must_use]
    pub fn is_expanded(&self, directory: &WorkspacePath) -> bool {
        self.tree.is_expanded(directory)
    }

    /// Highlights the file of `doc` and selects it for the rename action.
    pub fn set_active(&mut self, doc: Option<DocumentId>, cx: &mut Context<Self>) {
        if let Some(path) = doc
            .and_then(|doc| self.model.read(cx).session().document_path(doc))
            .cloned()
        {
            self.selected = Some(path);
            self.selected_kind = Some(EntryKind::Markdown);
        }
        if self.active != doc {
            self.active = doc;
            cx.notify();
        }
    }

    /// Collapses every directory in the tree.
    pub fn collapse_all(&mut self, cx: &mut Context<Self>) {
        self.tree.collapse_all(self.model.read(cx).session());
        cx.notify();
    }

    /// Re-reads the directories from disk.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.tree.refresh(self.model.read(cx).session());
        cx.notify();
    }

    /// Handles a click on row `index`: directories toggle, Markdown and PDF
    /// files are announced, other files do nothing.
    pub fn click_row(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(row) = self.tree.rows().get(index) else {
            return;
        };
        let path = row.entry.path.clone();
        self.selected = Some(path.clone());
        self.selected_kind = Some(row.entry.kind);
        self.context_menu = None;
        match row.entry.kind {
            EntryKind::Directory => {
                self.tree.toggle(&path, self.model.read(cx).session());
                cx.notify();
            }
            EntryKind::Markdown | EntryKind::Pdf => cx.emit(FilesEvent::OpenFile(path)),
            EntryKind::Other => {}
        }
    }

    /// The input used by the active create or rename dialog.
    #[must_use]
    pub fn name_field(&self) -> Option<&Entity<TextInput>> {
        self.dialog_field.as_ref()
    }

    /// The selected entry, used to choose the toolbar's create directory.
    #[must_use]
    pub fn selected_path(&self) -> Option<&WorkspacePath> {
        self.selected.as_ref()
    }

    /// The active create form's kind and target directory (`None` is the root).
    #[must_use]
    pub fn creating(&self) -> Option<(CreateKind, Option<&WorkspacePath>)> {
        self.create
            .as_ref()
            .map(|create| (create.kind, create.directory.as_ref()))
    }

    /// The target directory of the open context menu (`None` is the root).
    #[must_use]
    pub fn context_directory(&self) -> Option<Option<&WorkspacePath>> {
        self.context_menu
            .as_ref()
            .map(|menu| menu.directory.as_ref())
    }

    /// The path being renamed, if the rename dialog is open.
    #[must_use]
    pub fn renaming(&self) -> Option<&WorkspacePath> {
        self.rename.as_ref().map(|rename| &rename.from)
    }

    /// The non-blocking extension warning for the current rename value.
    #[must_use]
    pub fn rename_warning(&self, cx: &App) -> Option<SharedString> {
        let rename = self.rename.as_ref()?;
        let field = self.dialog_field.as_ref()?;
        markdown_extension_warning(&rename.from, field.read(cx).value(cx).as_ref())
    }

    /// A validation or workspace error from the active name form.
    #[must_use]
    pub fn error(&self) -> Option<&str> {
        self.error.as_ref().map(|error| error.as_ref())
    }

    /// Opens the context menu for a row. Directories contain the new entries;
    /// for a file, the entries are created beside it. Rename always targets the
    /// row itself.
    pub fn open_context_menu(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(row) = self.tree.rows().get(index) else {
            return;
        };
        let entry = row.entry.path.clone();
        let directory = if row.entry.kind == EntryKind::Directory {
            Some(entry.clone())
        } else {
            entry.parent()
        };
        self.selected = Some(entry.clone());
        self.selected_kind = Some(row.entry.kind);
        self.context_menu = Some(ContextMenu {
            entry: Some(entry),
            directory,
        });
        cx.notify();
    }

    /// The directory the toolbar creates in: the selected directory, the
    /// selected file's parent, or the root when nothing is selected (#33).
    #[must_use]
    pub fn selected_directory(&self) -> Option<WorkspacePath> {
        let selected = self.selected.as_ref()?;
        match self.selected_kind {
            Some(EntryKind::Directory) => Some(selected.clone()),
            _ => selected.parent(),
        }
    }

    /// Opens the context menu on blank space: creation happens at the root
    /// and no row is selected (#33).
    pub fn open_root_context_menu(&mut self, cx: &mut Context<Self>) {
        self.selected = None;
        self.selected_kind = None;
        self.context_menu = Some(ContextMenu {
            entry: None,
            directory: None,
        });
        cx.notify();
    }

    /// Starts one of the context menu's create actions.
    pub fn create_from_context(
        &mut self,
        kind: CreateKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = self.context_menu.clone() else {
            return;
        };
        self.start_create(kind, menu.directory, window, cx);
    }

    /// Starts the context menu's rename action.
    pub fn rename_from_context(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.context_menu.clone() else {
            return;
        };
        let Some(entry) = menu.entry else {
            return;
        };
        self.start_rename(entry, window, cx);
    }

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
            self.tree.expanded.insert(directory);
        }
        if kind == CreateKind::Directory {
            self.tree.expanded.insert(path.clone());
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
    fn reveal(&mut self, path: &WorkspacePath, cx: &mut Context<Self>) {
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
        _window: &mut Window,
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
        let result = self.model.update(cx, |model, cx| {
            let (to, changed) = {
                let session = model.session_mut();
                let to = session.resolve(&relative)?;
                let changed = session.rename_with_references(&rename.from, &to)?;
                (to, changed)
            };
            for id in changed {
                cx.emit(crate::model::ModelEvent::DocumentChanged(id));
            }
            cx.notify();
            Ok::<_, WorkspaceError>(to)
        });
        let to = result.map_err(|error| rename_error(&rename.from, &error))?;

        self.tree
            .path_renamed(&rename.from, &to, self.model.read(cx).session());
        self.selected = self
            .selected
            .take()
            .map(|path| path.rebase(&rename.from, &to).unwrap_or(path));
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

/// The byte range selected when a rename dialog opens: only the stem for
/// Markdown, the whole name for directories and other files.
fn rename_selection(from: &WorkspacePath) -> std::ops::Range<usize> {
    let name = from.file_name();
    let end = if from.is_markdown() {
        name.rsplit_once('.')
            .map_or(name.len(), |(stem, _)| stem.len())
    } else {
        name.len()
    };
    0..end
}

/// Warns when a Markdown extension is changed or removed. ASCII-case-only
/// extension changes are harmless and do not trigger a second confirmation.
fn markdown_extension_warning(from: &WorkspacePath, new_name: &str) -> Option<SharedString> {
    if !from.is_markdown() {
        return None;
    }
    fn extension(name: &str) -> Option<&str> {
        name.rsplit_once('.')
            .and_then(|(stem, extension)| (!stem.is_empty()).then_some(extension))
    }
    let before = extension(from.file_name());
    let after = extension(new_name.trim());
    let changed = match (before, after) {
        (Some(before), Some(after)) => !before.eq_ignore_ascii_case(after),
        (Some(_), None) => true,
        _ => false,
    };
    changed.then(|| i18n::tr("files.rename_extension_warning"))
}

fn rename_error(from: &WorkspacePath, error: &WorkspaceError) -> SharedString {
    i18n::text(
        "files.rename_failed",
        &[
            ("path".to_owned(), from.to_string()),
            ("error".to_owned(), error.to_string()),
        ],
        &format!("Cannot rename {from}: {error}"),
    )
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

/// `name` inside `directory`, or at the root when it is `None`.
fn join_name(directory: Option<&WorkspacePath>, name: &str) -> String {
    directory.map_or_else(
        || name.to_owned(),
        |directory| format!("{}/{name}", directory.as_str()),
    )
}

/// A create failure as readable text, never the error's `Debug` form (#33).
fn create_error(kind: CreateKind, error: &WorkspaceError) -> SharedString {
    i18n::text(
        "files.create_failed",
        &[
            ("kind".to_owned(), kind.noun().to_string()),
            ("error".to_owned(), error.to_string()),
        ],
        &format!("Cannot create {}: {error}", kind.noun()),
    )
}

/// Trims surrounding whitespace, then applies the name rules (#33).
fn validated_entry_name(name: &str) -> Result<&str, &'static str> {
    let name = name.trim();
    if name.is_empty() {
        return Err("files.empty_name");
    }
    if matches!(name, "." | "..")
        || name
            .chars()
            .any(|character| matches!(character, '/' | '\\') || character.is_control())
    {
        return Err("files.invalid_name");
    }
    Ok(name)
}

fn validated_name(name: &str, kind: CreateKind) -> Result<String, &'static str> {
    let name = validated_entry_name(name)?;
    if kind == CreateKind::Directory {
        return Ok(name.to_owned());
    }
    let markdown = name.rsplit_once('.').is_some_and(|(stem, extension)| {
        !stem.is_empty() && matches!(extension.to_ascii_lowercase().as_str(), "md" | "markdown")
    });
    if name.eq_ignore_ascii_case(".md") || name.eq_ignore_ascii_case(".markdown") {
        return Err("files.missing_stem");
    }
    Ok(if markdown {
        name.to_owned()
    } else {
        format!("{name}.md")
    })
}

impl Render for FilesPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::current(cx);
        let shell = theme.shell;
        let count = self.tree.rows().len();
        let toolbar = div()
            .flex_none()
            .h(px(shell.tab_height))
            .px(px(shell.panel_padding))
            .flex()
            .flex_row()
            .items_center()
            .justify_end()
            .gap(px(shell.gap))
            .border_b_1()
            .border_color(shell.border)
            .child(
                icon_button(
                    "new-markdown-file",
                    Icon::FilePlus,
                    i18n::tr("files.new_file"),
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    let directory = this.selected_directory();
                    this.start_create(CreateKind::MarkdownFile, directory, window, cx);
                })),
            )
            .child(
                icon_button("new-folder", Icon::FolderPlus, i18n::tr("files.new_folder")).on_click(
                    cx.listener(|this, _, window, cx| {
                        let directory = this.selected_directory();
                        this.start_create(CreateKind::Directory, directory, window, cx);
                    }),
                ),
            )
            .child(
                icon_button(
                    "files-collapse-all",
                    Icon::ListCollapse,
                    i18n::tr("files.collapse_all"),
                )
                .on_click(cx.listener(|this, _, _, cx| this.collapse_all(cx))),
            )
            .child(
                icon_button("files-refresh", Icon::Refresh, i18n::tr("files.refresh"))
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
            );
        div()
            .key_context("PicaFiles")
            .track_focus(&self.focus_handle)
            .size_full()
            .flex()
            .flex_col()
            .child(toolbar)
            .children(self.error.clone().map(|error| {
                div()
                    .flex_none()
                    .px(px(shell.panel_padding))
                    .py(px(shell.gap))
                    .text_color(theme.shell.danger)
                    .child(error)
            }))
            .child(
                div().flex_1().min_h_0().child(
                    div()
                        .size_full()
                        .child(test_target(
                            div().id("files-tree").size_full().child(
                                uniform_list(
                                    "files",
                                    count,
                                    cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                                        let theme = Theme::current(cx);
                                        let model = this.model.read(cx);
                                        let active_path = this
                                            .active
                                            .and_then(|doc| model.session().document_path(doc));
                                        let rows: Vec<_> = range
                                            .filter_map(|index| {
                                                let row = this.tree.rows().get(index)?.clone();
                                                let open = model
                                                    .session()
                                                    .find_open(&row.entry.path)
                                                    .and_then(|doc| model.document(doc));
                                                let dirty = open
                                                    .is_some_and(|document| document.is_dirty());
                                                let is_active =
                                                    active_path == Some(&row.entry.path);
                                                Some(file_row(
                                                    cx.entity(),
                                                    index,
                                                    row,
                                                    dirty,
                                                    is_active,
                                                    theme.clone(),
                                                ))
                                            })
                                            .collect();
                                        rows
                                    }),
                                )
                                .track_scroll(&self.scroll_handle)
                                .size_full(),
                            ),
                        ))
                        .with_context_menu({
                            let files = cx.entity();
                            move |window, cx| {
                                files.update(cx, |this, cx| this.open_root_context_menu(cx));
                                context_menu_for(&files, window, cx)
                            }
                        }),
                ),
            )
    }
}

/// One row of the tree, with its right-click menu attached around it so the
/// menu never takes part in the tree's layout (#33).
fn file_row(
    files: Entity<FilesPanel>,
    index: usize,
    row: TreeRow,
    dirty: bool,
    is_active: bool,
    theme: Theme,
) -> impl IntoElement {
    let directory = row.entry.kind == EntryKind::Directory;
    let disclosure = directory.then(|| {
        let icon = if row.expanded {
            Icon::ChevronDown
        } else {
            Icon::ChevronRight
        };
        icon.element()
            .size(theme.shell.icon_size)
            .color(theme.text_muted)
    });
    let leading = div()
        .flex_none()
        .w(px(theme.shell.icon_size))
        .children(disclosure);
    let icon = match (row.entry.kind, row.expanded) {
        (EntryKind::Directory, true) => Icon::FolderOpen,
        (EntryKind::Directory, false) => Icon::Folder,
        (EntryKind::Markdown, _) => Icon::FileText,
        (EntryKind::Pdf | EntryKind::Other, _) => Icon::File,
    };
    let muted = row.entry.kind == EntryKind::Other;
    let mut item = ListRow::new(("file-row", index), row.entry.name.clone())
        .leading(leading)
        .icon(icon)
        .depth(row.depth)
        .indent_guides(true)
        .active(is_active)
        .muted(muted)
        .tooltip(row.entry.path.to_string())
        .on_click({
            let files = files.clone();
            move |_, _, cx| {
                files.update(cx, |this, cx| this.click_row(index, cx));
            }
        });
    if dirty {
        item = item.detail(dirty_dot(&theme));
    }
    div().child(item).with_context_menu({
        let files = files.clone();
        move |window, cx| {
            files.update(cx, |this, cx| this.open_context_menu(index, cx));
            context_menu_for(&files, window, cx)
        }
    })
}

/// The floating menu of a row or of blank space: creation in the target
/// directory, then entry operations captured for the exact row (#33/#34).
fn context_menu_for(files: &Entity<FilesPanel>, _window: &mut Window, cx: &mut App) -> Menu {
    // Capture the target in the actions, then clear the panel's transient
    // state immediately. Escape/outside dismissal therefore cannot leave a
    // stale menu target behind (#33).
    let target = files.update(cx, |this, _| this.context_menu.take());
    let mut menu = Menu::new();
    for kind in [CreateKind::MarkdownFile, CreateKind::Directory] {
        let files = files.clone();
        let directory = target.as_ref().and_then(|target| target.directory.clone());
        menu = menu.item(kind.noun(), move |window, cx| {
            files.update(cx, |this, cx| {
                this.start_create(kind, directory.clone(), window, cx)
            });
        });
    }
    if let Some(entry) = target.and_then(|target| target.entry) {
        let rename_files = files.clone();
        let rename_entry = entry.clone();
        let reveal_files = files.clone();
        let reveal_entry = entry.clone();
        let delete_files = files.clone();
        let delete_entry = entry.clone();
        let copy_path = entry.to_string();
        menu = menu
            .separator()
            .item(i18n::tr("files.rename"), move |window, cx| {
                rename_files.update(cx, |this, cx| {
                    this.start_rename(rename_entry.clone(), window, cx)
                });
            })
            .item(i18n::tr("files.copy_relative_path"), move |_, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(copy_path.clone()));
            })
            .item(i18n::tr("files.show_in_file_manager"), move |_, cx| {
                reveal_files.update(cx, |this, cx| this.show_in_file_manager(&reveal_entry, cx));
            })
            .separator()
            .item(i18n::tr("files.move_to_trash"), move |window, cx| {
                delete_files.update(cx, |this, cx| {
                    this.start_delete(delete_entry.clone(), window, cx)
                });
            });
    }
    menu
}

#[cfg(test)]
mod tests {
    use super::*;
    use pica_workspace::WorkspaceConfig;

    fn workspace() -> (tempfile::TempDir, WorkspaceSession) {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::create_dir_all(dir.path().join("notes/deep")).expect("dirs");
        std::fs::write(dir.path().join("a.md"), "# a").expect("file");
        std::fs::write(dir.path().join("notes/b.md"), "# b").expect("file");
        std::fs::write(dir.path().join("notes/deep/c.md"), "# c").expect("file");
        let session =
            WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).expect("workspace");
        (dir, session)
    }

    fn names(tree: &FileTree) -> Vec<(String, usize)> {
        tree.rows()
            .iter()
            .map(|row| (row.entry.name.clone(), row.depth))
            .collect()
    }

    #[test]
    fn only_the_root_is_listed_until_a_directory_expands() {
        let (_dir, session) = workspace();
        let mut tree = FileTree::new();
        tree.refresh(&session);
        assert_eq!(names(&tree), [("notes".into(), 0), ("a.md".into(), 0)]);
    }

    #[test]
    fn expanding_lists_children_and_collapsing_hides_them() {
        let (_dir, session) = workspace();
        let mut tree = FileTree::new();
        tree.refresh(&session);
        let notes = tree.rows()[0].entry.path.clone();
        tree.toggle(&notes, &session);
        assert_eq!(
            names(&tree),
            [
                ("notes".into(), 0),
                ("deep".into(), 1),
                ("b.md".into(), 1),
                ("a.md".into(), 0)
            ]
        );
        assert!(tree.rows()[0].expanded);
        tree.toggle(&notes, &session);
        assert_eq!(tree.rows().len(), 2);
    }

    #[test]
    fn collapse_all_hides_descendants_and_clears_nested_expansion() {
        let (_dir, session) = workspace();
        let mut tree = FileTree::new();
        tree.refresh(&session);
        let notes = tree.rows()[0].entry.path.clone();
        tree.toggle(&notes, &session);
        let deep = tree.rows()[1].entry.path.clone();
        tree.toggle(&deep, &session);
        assert!(tree.is_expanded(&notes));
        assert!(tree.is_expanded(&deep));

        tree.collapse_all(&session);
        assert_eq!(names(&tree), [("notes".into(), 0), ("a.md".into(), 0)]);
        assert!(!tree.is_expanded(&notes));
        assert!(!tree.is_expanded(&deep));

        tree.toggle(&notes, &session);
        assert_eq!(
            names(&tree),
            [
                ("notes".into(), 0),
                ("deep".into(), 1),
                ("b.md".into(), 1),
                ("a.md".into(), 0)
            ]
        );
        assert!(!tree.is_expanded(&deep));
    }

    #[test]
    fn expansion_survives_a_refresh_and_nested_state_is_kept() {
        let (dir, session) = workspace();
        let mut tree = FileTree::new();
        tree.refresh(&session);
        let notes = tree.rows()[0].entry.path.clone();
        tree.toggle(&notes, &session);
        let deep = tree.rows()[1].entry.path.clone();
        tree.toggle(&deep, &session);
        std::fs::write(dir.path().join("notes/new.md"), "# n").expect("file");
        tree.refresh(&session);
        let listed = names(&tree);
        assert!(listed.contains(&("c.md".into(), 2)), "{listed:?}");
        assert!(listed.contains(&("new.md".into(), 1)), "{listed:?}");
    }

    #[test]
    fn renaming_an_expanded_directory_rebases_all_expansion_state() {
        let (_dir, mut session) = workspace();
        let mut tree = FileTree::new();
        tree.refresh(&session);
        let notes = tree.rows()[0].entry.path.clone();
        tree.toggle(&notes, &session);
        let deep = tree.rows()[1].entry.path.clone();
        tree.toggle(&deep, &session);
        let renamed = session.resolve("新 notes").expect("rename target");
        session.rename(&notes, &renamed).expect("rename");

        tree.path_renamed(&notes, &renamed, &session);
        assert_eq!(
            names(&tree),
            [
                ("新 notes".into(), 0),
                ("deep".into(), 1),
                ("c.md".into(), 2),
                ("b.md".into(), 1),
                ("a.md".into(), 0),
            ]
        );
        assert!(tree.is_expanded(&renamed));
        let deep = session.resolve("新 notes/deep").expect("new deep");
        assert!(tree.is_expanded(&deep));
    }

    #[test]
    fn a_deleted_expanded_directory_drops_out() {
        let (dir, session) = workspace();
        let mut tree = FileTree::new();
        tree.refresh(&session);
        let notes = tree.rows()[0].entry.path.clone();
        tree.toggle(&notes, &session);
        std::fs::remove_dir_all(dir.path().join("notes")).expect("remove");
        tree.refresh(&session);
        assert_eq!(names(&tree), [("a.md".into(), 0)]);
        assert!(!tree.is_expanded(&notes));
    }

    #[test]
    fn create_names_are_validated_without_touching_paths() {
        assert_eq!(
            validated_name("中文 notes", CreateKind::MarkdownFile).as_deref(),
            Ok("中文 notes.md")
        );
        assert_eq!(
            validated_name("README.MARKDOWN", CreateKind::MarkdownFile).as_deref(),
            Ok("README.MARKDOWN")
        );
        assert_eq!(
            validated_name("中文 notes", CreateKind::Directory).as_deref(),
            Ok("中文 notes")
        );
        for invalid in ["", "  ", ".", "..", "../escape", "a/b", "a\\b", "a\0b"] {
            assert!(
                validated_name(invalid, CreateKind::Directory).is_err(),
                "{invalid:?}"
            );
            assert!(
                validated_name(invalid, CreateKind::MarkdownFile).is_err(),
                "{invalid:?}"
            );
        }
        assert!(validated_name(".md", CreateKind::MarkdownFile).is_err());
    }
}
