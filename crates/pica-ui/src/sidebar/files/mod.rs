//! The Files panel: a lazy, virtualised folder tree.

mod dialogs;
mod dnd;
mod follow;
mod incomplete;
mod keys;
mod moves;
mod names;
mod nav;
mod plan;
mod row;
mod site;
mod tree;

use gpui::{App, Context, Entity, EventEmitter, FocusHandle, SharedString, Subscription, Window};
use pica_settings::FileOpenGesture;
use pica_workspace::{EntryKind, FileChanges, WorkspacePath};

use crate::components::TextInput;
use crate::i18n::{self, Locale};
use crate::model::WorkspaceModel;
use crate::settings::SettingsManager;
pub(crate) use dnd::DraggedEntry;
pub(crate) use keys::bindings_for;
use names::markdown_extension_warning;
pub use tree::{FileTree, TreeRow};

fn file_open_gesture(cx: &gpui::App) -> FileOpenGesture {
    SettingsManager::global(cx).map_or(FileOpenGesture::default(), |manager| {
        manager.read(cx).settings().files.open_gesture
    })
}

/// What the Files panel announces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FilesEvent {
    /// Browse this folder in the main pane (None is the workspace root).
    BrowseFolder(Option<WorkspacePath>),
    /// The user requested a file open using the saved location preference.
    OpenFile(WorkspacePath),
    /// Preview a file in the active pane without leaving the tree.
    PreviewFile(WorkspacePath),
    /// Open the file in a new pane.
    OpenFileInSplit(WorkspacePath),
    /// The user explicitly requested a new window for this file.
    OpenFileInNewWindow(WorkspacePath),
    /// Focus a newly created note in the workbench that created it.
    OpenCreatedFile(WorkspacePath),
    /// Open a media file and start playback through the resource router.
    PlayMedia(WorkspacePath),
    /// Export the exact Markdown file chosen in the context menu.
    ExportFile(WorkspacePath),
    /// Export the whole workspace as a static website (context menu).
    ExportSite,
    /// Publish a website to a Git remote.
    PublishSite,
    /// Publish the whole workspace as the GitHub docs site (context menu).
    PublishGitHubDocs,
    /// A Feishu command on this note, or for Import this folder (None is
    /// the root).
    Feishu(FeishuCommand, Option<WorkspacePath>),
    /// The interactive tree's Git-ignore display preference changed. This
    /// never changes the default document list or workspace access gates.
    GitIgnoreVisibilityChanged(bool),
    /// A file or directory was renamed; open documents inside it now go by
    /// paths under `to`.
    Renamed {
        /// The path before the rename.
        from: WorkspacePath,
        /// The path after the rename.
        to: WorkspacePath,
    },
}

/// The Feishu commands of the Files context menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeishuCommand {
    /// Import a document into the folder.
    Import,
    /// Link the note to an existing document.
    Link,
    /// Create a document from the note.
    Create,
    /// Sync the note.
    Sync,
    /// Show how the note differs from its document.
    Diff,
    /// Unlink the note.
    Unlink,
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
    active: Option<WorkspacePath>,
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
    /// The collapsed folder a drag is resting on, about to open.
    hover_expand: Option<dnd::HoverExpand>,
    drag_destination: Option<(WorkspacePath, bool)>,
    error: Option<SharedString>,
    /// The website's list and what hides each document (#231).
    site: site::SiteMarks,
    /// Scrolls the tree to a newly created entry (#33).
    scroll_handle: gpui::UniformListScrollHandle,
    _model_changed: Subscription,
    _locale: Subscription,
    _focus: [Subscription; 2],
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
        let site = if crate::shell::site_publish::PLUGIN.enabled(cx) {
            site::SiteMarks::load(model.read(cx).session())
        } else {
            site::SiteMarks::default()
        };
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
        let focus_handle = cx.focus_handle();
        let focus = [
            cx.on_focus_in(&focus_handle, window, |_, _, cx| cx.notify()),
            cx.on_focus_out(&focus_handle, window, |_, _, _, cx| cx.notify()),
        ];
        Self {
            model,
            tree,
            active: None,
            focus_handle,
            dialog_field: None,
            create: None,
            rename: None,
            selected: None,
            selected_kind: None,
            context_menu: None,
            hover_expand: None,
            drag_destination: None,
            error: None,
            site,
            scroll_handle: gpui::UniformListScrollHandle::new(),
            _model_changed: model_changed,
            _locale: locale,
            _focus: focus,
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

    /// Whether the Files tree displays Git-ignored entries. This affects only
    /// interactive directory listings, not search, indexing, links or MCP.
    #[must_use]
    pub fn show_gitignored(&self) -> bool {
        self.tree.show_gitignored()
    }

    /// Restores the display preference without announcing a user change.
    pub(crate) fn restore_gitignore_visibility(&mut self, show: bool, cx: &mut Context<Self>) {
        if self
            .tree
            .set_show_gitignored(show, self.model.read(cx).session())
        {
            cx.notify();
        }
    }

    /// Toggles Git-ignored entries in the Files tree and asks the workbench to
    /// persist the preference for this workspace.
    pub fn toggle_gitignore_visibility(&mut self, cx: &mut Context<Self>) {
        let show = !self.tree.show_gitignored();
        if self
            .tree
            .set_show_gitignored(show, self.model.read(cx).session())
        {
            cx.emit(FilesEvent::GitIgnoreVisibilityChanged(show));
            cx.notify();
        }
    }

    /// Highlights any active workspace file and selects it for rename.
    pub fn set_active(&mut self, path: Option<WorkspacePath>, cx: &mut Context<Self>) {
        if let Some(path) = path.as_ref() {
            self.select_path(path);
        }
        if self.active != path {
            self.active = path;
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
        self.reload_site_marks(cx);
        cx.notify();
    }

    /// Re-reads only the directories a watcher batch touched.
    pub fn refresh_changes(&mut self, changes: &FileChanges, cx: &mut Context<Self>) {
        self.tree
            .apply_changes(changes, self.model.read(cx).session());
        self.reload_site_marks(cx);
        cx.notify();
    }

    /// Handles a single click on a file-tree row.
    pub fn click_row(&mut self, index: usize, cx: &mut Context<Self>) {
        self.pointer_click(index, 1, cx);
    }

    fn pointer_click(&mut self, index: usize, count: usize, cx: &mut Context<Self>) {
        let gesture = file_open_gesture(cx);
        let open: Option<fn(WorkspacePath) -> FilesEvent> = match (gesture, count) {
            (FileOpenGesture::Preview, 1) => Some(FilesEvent::PreviewFile),
            (FileOpenGesture::Preview | FileOpenGesture::DoubleClick, 2)
            | (FileOpenGesture::SingleClick, 1) => Some(FilesEvent::OpenFile),
            _ => None,
        };
        self.select_or_open(index, open, count == 1, cx);
    }

    fn activate_tree_row(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(row) = self.tree.rows().get(index) else {
            return;
        };
        if row.entry.kind == EntryKind::Directory {
            let path = row.entry.path.clone();
            self.select_path(&path);
            self.context_menu = None;
            self.tree.toggle(&path, self.model.read(cx).session());
            cx.notify();
        } else {
            self.select_or_open(index, Some(FilesEvent::OpenFile), false, cx);
        }
    }

    fn select_or_open(
        &mut self,
        index: usize,
        open_file: Option<fn(WorkspacePath) -> FilesEvent>,
        browse_folder: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(row) = self.tree.rows().get(index) else {
            return;
        };
        let path = row.entry.path.clone();
        self.selected = Some(path.clone());
        self.selected_kind = Some(row.entry.kind);
        self.context_menu = None;
        match row.entry.kind {
            EntryKind::Directory if browse_folder => {
                if !row.expanded {
                    self.tree.toggle(&path, self.model.read(cx).session());
                }
                cx.emit(FilesEvent::BrowseFolder(Some(path)));
            }
            EntryKind::Markdown | EntryKind::Pdf | EntryKind::Other => {
                if let Some(open_file) = open_file {
                    cx.emit(open_file(path));
                }
            }
            _ => {}
        }
        cx.notify();
    }

    /// Selects the row of `path` (and remembers its kind) without scrolling.
    fn select_path(&mut self, path: &WorkspacePath) {
        self.selected_kind = self
            .tree
            .rows()
            .iter()
            .find(|row| &row.entry.path == path)
            .map(|row| row.entry.kind);
        self.selected = Some(path.clone());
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
}
