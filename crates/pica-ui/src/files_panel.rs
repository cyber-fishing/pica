//! Rune-native Files sidebar panel: lazy virtualized folder tree, keyboard
//! navigation, frosted modal dialogs, plugin-gated right-click context menu,
//! internal drag-and-drop, and external OS file import.
//!
//! All filesystem sandboxing, reference rewriting, external copy planning, and
//! `.pica-site.toml` persistence stay in `pica-workspace`. Document text never
//! lives here; `TextEdit` is used exclusively for short dialog/filter chrome.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::f32::consts::FRAC_PI_2;
use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use std::time::Duration;

use pica_settings::{FileOpenGesture, PluginSettings};
use pica_workbench::actions;
use pica_workbench::plugins::ids as plugin_ids;
use pica_workspace::{
    DocumentId, EntryKind, FileChanges, HiddenBy, SiteVisibility, TreeEntry, WorkspaceError,
    WorkspacePath, WorkspaceSession, markdown_name_parts, page_hidden_by_front_matter,
};
use rune::{
    Color, Cursor, DragPayload, El, GrowthSpec, Icon, InputMode, Key, KeyEvent, Mods, PayloadHover,
    PointerPress, ScrollSpec, Spring, TextEdit, Tx, WakeKey, col, el, icon, row, text, text_input,
};
use rune_kit::ScrollBar as _;
use rune_kit::{
    Button, ButtonVariant, ControlSize, Dialog, IconButton, IconButtonVariant, Kit, Menu, MenuItem,
    Placement, context_menu, glyphs,
};

use crate::i18n::{text as i18n_text, tr};
use crate::theme::{WorkbenchTheme, focus_color};

// ── Element keys & layout constants ──────────────────────────────────────────

/// Root key of the Files sidebar panel.
pub(crate) const FILES_PANEL_KEY: &str = "files-panel";
/// Key of the focusable scroll viewport hosting the virtualized file tree.
pub(crate) const FILES_TREE_SCROLL_KEY: &str = "files-tree-scroll";
/// Key of the `virtual_rows` growth stack inside the Files tree viewport.
pub(crate) const FILES_TREE_LIST_KEY: &str = "files-tree";
/// Key of the Workspace Root button in the toolbar.
pub(crate) const FILES_WORKSPACE_ROOT_KEY: &str = "files-workspace-root";
/// Key of the New Note toolbar button.
pub(crate) const FILES_NEW_NOTE_KEY: &str = "files-new-note";
/// Key of the Show/Hide `.gitignore` eye toggle in the toolbar.
pub(crate) const FILES_GITIGNORE_TOGGLE_KEY: &str = "files-toggle-gitignored";
/// Key of the Drill-Down / Tree navigation mode toggle button in the toolbar.
pub(crate) const FILES_NAV_MODE_TOGGLE_KEY: &str = "files-nav-mode-toggle";
/// Key of the Drill-Down "Up one level" scope back button.
pub(crate) const FILES_DRILL_UP_KEY: &str = "files-drill-up";
/// Key of the Workspace Actions overflow menu in the toolbar.
pub(crate) const FILES_WORKSPACE_MENU_KEY: &str = "files-workspace-menu";
/// Key of the row/root right-click context menu.
pub(crate) const FILES_CONTEXT_MENU_KEY: &str = "files-context-menu";
/// Key of the active modal dialog's text input.
pub(crate) const FILES_DIALOG_INPUT_KEY: &str = "files-dialog-input";
/// Key of the Move-to-Folder dialog filter input.
pub(crate) const FILES_MOVE_FILTER_KEY: &str = "files-move-filter";
/// Key of the `.pica-site.toml` parse error banner.
pub(crate) const FILES_SITE_CONFIG_ERROR_KEY: &str = "files-site-config-error";
/// Key of the panel error banner.
pub(crate) const FILES_ERROR_BANNER_KEY: &str = "files-error-banner";
/// In-app drag payload tag shared with editor panes.
pub(crate) const DRAG_ENTRY_TAG: &str = "pica/files-entry";

const ROW_HEIGHT: f32 = 25.0;
const INDENT_STEP: f32 = 13.0;
const HOVER_EXPAND_DELAY: Duration = Duration::from_millis(600);
const HOVER_EXPAND_WAKE_KEY: WakeKey = WakeKey::new(0x5049_4341_4649_4C45);
const MAX_SKIPPED_LISTED: usize = 10;
const MAX_MOVE_FOLDERS: usize = 2_000;

static ICON_FILE_PLUS: Icon = Icon {
    name: "pica-file-plus",
    view: 16.0,
    body: concat!(
        r#"<path d="M3.5 1.5H9.5L12.5 4.5V14.5H3.5V1.5Z" stroke="currentColor" stroke-linejoin="round"/>"#,
        r#"<path d="M9.5 1.5V4.5H12.5" stroke="currentColor" stroke-linejoin="round"/>"#,
        r#"<path d="M8 7.5V11.5M6 9.5H10" stroke="currentColor" stroke-linecap="round"/>"#,
    ),
};

static ICON_ELLIPSIS: Icon = Icon {
    name: "pica-ellipsis",
    view: 16.0,
    body: concat!(
        r#"<circle cx="3.5" cy="8" r="1.15" fill="currentColor"/>"#,
        r#"<circle cx="8" cy="8" r="1.15" fill="currentColor"/>"#,
        r#"<circle cx="12.5" cy="8" r="1.15" fill="currentColor"/>"#,
    ),
};

static ICON_DRILL_MODE: Icon = Icon {
    name: "pica-files-drill-mode",
    view: 16.0,
    body: concat!(
        r#"<rect x="2" y="2.5" width="12" height="3.2" rx="1" stroke="currentColor"/>"#,
        r#"<rect x="2" y="7.5" width="12" height="6" rx="1" stroke="currentColor"/>"#,
    ),
};

static ICON_TREE_MODE: Icon = Icon {
    name: "pica-files-tree-mode",
    view: 16.0,
    body: concat!(
        r#"<path d="M3 3H13M6 8H13M6 13H13" stroke="currentColor" stroke-linecap="round"/>"#,
        r#"<path d="M3 3V13H6" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round"/>"#,
    ),
};

/// Navigation mode of the Files sidebar panel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum FilesNavMode {
    /// Scoped single-level drill-down view (clean, zero nested indentation clutter).
    DrillDown,
    /// Classic recursive collapsible directory tree.
    #[default]
    Tree,
}

const FEISHU_NOTE_COMMANDS: [(&str, &str); 5] = [
    (actions::FEISHU_SYNC_ID, "feishu_sync.sync_title"),
    (actions::FEISHU_DIFF_ID, "feishu_sync.diff_title"),
    (actions::FEISHU_LINK_ID, "feishu_sync.link_title"),
    (actions::FEISHU_CREATE_ID, "feishu_sync.create_title"),
    (actions::FEISHU_UNLINK_ID, "feishu_sync.unlink_title"),
];

// ── Public actions & drag payload ────────────────────────────────────────────

/// Side-effect actions emitted by the Files panel to the workbench host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FilesAction {
    /// Open a file using the default open target.
    OpenFile(String),
    /// Preview a file in the active pane without pinning it.
    PreviewFile(String),
    /// Open a file in a split pane.
    OpenSplit(String),
    /// Open a file in a new workbench window.
    OpenNewWindow(String),
    /// Open an audio or video file and start media playback.
    PlayMedia(String),
    /// Open the Folder Browser at `Some(relative_dir)` or `None` (workspace root).
    OpenFolderBrowser(Option<String>),
    /// Prune empty directories (including `.DS_Store`-only folders) inside the workspace.
    CleanEmptyFolders,
    /// Export the chosen Markdown file.
    ExportFile(String),
    /// Export the workspace as a static website.
    ExportSite,
    /// Publish the workspace website to a Git remote.
    PublishSite,
    /// Publish the workspace as GitHub docs.
    PublishGitHubDocs,
    /// Website visibility in `.pica-site.toml` was toggled for this path.
    ToggleSiteVisibility(String),
    /// Trigger a Feishu command (`actions::FEISHU_*_ID`) on an optional path.
    FeishuAction(&'static str, Option<String>),
    /// The tree's `.gitignore` visibility toggle changed.
    GitIgnoreVisibilityChanged(bool),
    /// A file or directory was renamed or moved with reference updates applied.
    Renamed {
        /// Workspace-relative path before the rename/move.
        from: String,
        /// Workspace-relative path after the rename/move.
        to: String,
        /// Open document IDs relocated or edited by the reference plan.
        changed_documents: Vec<DocumentId>,
    },
    /// Workspace entries were created, renamed, moved, imported, deleted, or toggled.
    FilesMutated,
    /// Toggle ★ star/pin state for a workspace-relative Markdown note.
    ToggleStar(String),
    /// User-facing informational or error message for toast / notification center.
    ShowNotice(String),
}

/// Kind of entry created by the Create modal dialog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CreateKind {
    /// A Markdown file (auto-appends `.md` when no Markdown extension is given).
    MarkdownFile,
    /// A workspace directory.
    Directory,
}

impl CreateKind {
    /// Localized noun for this entry kind.
    #[must_use]
    pub(crate) fn noun(self) -> String {
        match self {
            Self::MarkdownFile => tr("files.markdown_file"),
            Self::Directory => tr("files.folder"),
        }
    }
}

/// Payload carried by an in-app tree drag (`rune::app_drag`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DraggedEntry {
    /// Workspace-relative path of the dragged entry.
    pub path: WorkspacePath,
    /// Entry kind (file or directory).
    pub kind: EntryKind,
}

impl DraggedEntry {
    /// Whether dropping this entry on an editor pane opens it in a tab.
    #[must_use]
    pub(crate) fn opens_in_tab(&self) -> bool {
        self.kind != EntryKind::Directory
    }
}

/// Why a move destination is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MoveRefusal {
    /// The entry was targeted onto itself.
    Itself,
    /// The target is already the entry's parent directory.
    SameParent,
    /// The target lies inside the directory being moved.
    Descendant,
}

// ── Pure domain helpers ──────────────────────────────────────────────────────

/// Computes the workspace-relative destination path when moving `from` into
/// `target` (`None` is the workspace root), keeping `from`'s file name.
pub(crate) fn move_plan(
    from: &WorkspacePath,
    target: Option<&WorkspacePath>,
) -> Result<String, MoveRefusal> {
    if let Some(target) = target {
        if target == from {
            return Err(MoveRefusal::Itself);
        }
        if target.rebase(from, from).is_some() {
            return Err(MoveRefusal::Descendant);
        }
    }
    if from.parent().as_ref() == target {
        return Err(MoveRefusal::SameParent);
    }
    Ok(join_name(target, from.file_name()))
}

/// Stable virtual-row element key free of `/` so Rune scoped scroll keys never
/// split nested paths into ancestor segments.
#[must_use]
pub(crate) fn row_key(path: &WorkspacePath) -> String {
    let raw = path.as_str();
    let mut out = String::with_capacity(10 + raw.len());
    out.push_str("files-row-");
    for ch in raw.chars() {
        match ch {
            '%' => out.push_str("%25"),
            '/' => out.push_str("%2F"),
            other => out.push(other),
        }
    }
    out
}

/// Byte range initially selected when opening the Rename dialog: stem only for
/// Markdown files, whole name for folders and non-Markdown files.
#[must_use]
pub(crate) fn rename_selection(from: &WorkspacePath) -> std::ops::Range<usize> {
    let name = from.file_name();
    let end = markdown_name_parts(name)
        .filter(|(stem, _)| !stem.is_empty())
        .map_or(name.len(), |(stem, _)| stem.len());
    0..end
}

/// Non-blocking warning when a Markdown file's extension is changed or removed.
/// ASCII-case-only changes (`.md` -> `.MD`) do not warn.
#[must_use]
pub(crate) fn markdown_extension_warning(from: &WorkspacePath, new_name: &str) -> Option<String> {
    let (stem, before) = markdown_name_parts(from.file_name())?;
    if stem.is_empty() {
        return None;
    }
    let after = new_name
        .trim()
        .rsplit_once('.')
        .and_then(|(s, ext)| (!s.is_empty()).then_some(ext));
    let changed = after.is_none_or(|ext| !before.eq_ignore_ascii_case(ext));
    changed.then(|| tr("files.rename_extension_warning"))
}

/// Joins `name` beneath `directory`, or returns `name` at workspace root.
#[must_use]
pub(crate) fn join_name(directory: Option<&WorkspacePath>, name: &str) -> String {
    directory.map_or_else(|| name.to_owned(), |dir| format!("{}/{name}", dir.as_str()))
}

/// Validates a single entry name (trimmed, non-empty, not `.` or `..`, no path
/// separators or control characters).
pub(crate) fn validated_entry_name(name: &str) -> Result<&str, &'static str> {
    let name = name.trim();
    if name.is_empty() {
        return Err("files.empty_name");
    }
    if matches!(name, "." | "..")
        || name
            .chars()
            .any(|ch| matches!(ch, '/' | '\\') || ch.is_control())
    {
        return Err("files.invalid_name");
    }
    Ok(name)
}

/// Validates a create name and auto-appends `.md` for [`CreateKind::MarkdownFile`].
pub(crate) fn validated_name(name: &str, kind: CreateKind) -> Result<String, &'static str> {
    let name = validated_entry_name(name)?;
    if kind == CreateKind::Directory {
        return Ok(name.to_owned());
    }
    match markdown_name_parts(name) {
        Some(("", _)) => Err("files.missing_stem"),
        Some(_) => Ok(name.to_owned()),
        None => Ok(format!("{name}.md")),
    }
}

/// Formats up to 10 unreadable Markdown paths with an `"and N more"` line.
#[must_use]
pub(crate) fn skipped_summary(skipped: &[PathBuf]) -> String {
    let mut lines: Vec<String> = skipped
        .iter()
        .take(MAX_SKIPPED_LISTED)
        .map(|path| path.display().to_string())
        .collect();
    let more = skipped.len().saturating_sub(MAX_SKIPPED_LISTED);
    if more > 0 {
        lines.push(i18n_text(
            "files.rename_incomplete_more",
            &[("count".to_owned(), more.to_string())],
            &format!("and {more} more"),
        ));
    }
    lines.join("\n")
}

/// Whether `path` has a playable audio or video file extension.
#[must_use]
pub(crate) fn is_media_playback_extension(path: &WorkspacePath) -> bool {
    Path::new(path.file_name())
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "wav"
                    | "mp3"
                    | "aac"
                    | "flac"
                    | "aiff"
                    | "aif"
                    | "caf"
                    | "ogg"
                    | "opus"
                    | "oga"
                    | "mp4"
                    | "m4a"
                    | "m4v"
                    | "mov"
                    | "webm"
                    | "mkv"
                    | "ogv"
            )
        })
}

/// Display name for the workspace root folder.
#[must_use]
pub(crate) fn workspace_name(root: &Path) -> String {
    root.file_name()
        .unwrap_or(root.as_os_str())
        .to_string_lossy()
        .into_owned()
}

fn path_error(
    key: &str,
    verb: &str,
    path: &WorkspacePath,
    error: &dyn std::fmt::Display,
) -> String {
    i18n_text(
        key,
        &[
            ("path".to_owned(), path.to_string()),
            ("error".to_owned(), error.to_string()),
        ],
        &format!("Cannot {verb} {path}: {error}"),
    )
}

fn create_error(kind: CreateKind, error: &WorkspaceError) -> String {
    let noun = kind.noun();
    i18n_text(
        "files.create_failed",
        &[
            ("kind".to_owned(), noun.clone()),
            ("error".to_owned(), error.to_string()),
        ],
        &format!("Cannot create {noun}: {error}"),
    )
}

fn move_refusal_message(refusal: MoveRefusal) -> String {
    match refusal {
        MoveRefusal::SameParent => tr("files.move_same_folder"),
        MoveRefusal::Itself | MoveRefusal::Descendant => tr("files.move_inside_itself"),
    }
}

fn import_error(target: Option<&WorkspacePath>, error: &WorkspaceError) -> String {
    let label = target.map_or_else(|| tr("files.workspace_root"), ToString::to_string);
    i18n_text(
        "files.import_failed",
        &[
            ("target".to_owned(), label.clone()),
            ("error".to_owned(), error.to_string()),
        ],
        &format!("Cannot copy into {label}: {error}"),
    )
}

fn skipped_import_notice(count: usize) -> String {
    i18n_text(
        "files.import_skipped",
        &[("count".to_owned(), count.to_string())],
        &format!("Skipped {count} items that are not regular files or folders."),
    )
}

// ── Site visibility state ────────────────────────────────────────────────────

/// Why the published website leaves a file or folder out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SiteReason {
    /// Document front matter sets `publish: false`, `draft: true`, or is unclear.
    FrontMatter,
    /// An ancestor folder is listed in `.pica-site.toml`.
    Folder(String),
    /// The entry itself is listed in `.pica-site.toml`.
    Listed,
}

impl SiteReason {
    /// Resolves the highest-precedence hide reason for `path`.
    #[must_use]
    pub(crate) fn of(list: &SiteVisibility, path: &str, front_matter: bool) -> Option<Self> {
        if front_matter {
            return Some(Self::FrontMatter);
        }
        match list.hidden_by(path)? {
            HiddenBy::Folder(folder) => Some(Self::Folder(folder)),
            HiddenBy::Listed => Some(Self::Listed),
        }
    }

    /// Second tooltip line explaining why this entry is kept off the website.
    #[must_use]
    pub(crate) fn tooltip(&self) -> String {
        match self {
            Self::FrontMatter => tr("site_visibility.hidden_front_matter"),
            Self::Folder(folder) => i18n_text(
                "site_visibility.hidden_folder",
                &[("folder".to_owned(), folder.clone())],
                &format!("Not published: the folder {folder} is hidden"),
            ),
            Self::Listed => tr("site_visibility.hidden_listed"),
        }
    }

    /// Blocking explanation when `.pica-site.toml` alone cannot show this entry.
    #[must_use]
    pub(crate) fn blocker(&self) -> Option<String> {
        match self {
            Self::FrontMatter => Some(tr("site_visibility.blocked_front_matter")),
            Self::Folder(folder) => Some(i18n_text(
                "site_visibility.blocked_folder",
                &[("folder".to_owned(), folder.clone())],
                &format!("The folder {folder} is hidden."),
            )),
            Self::Listed => None,
        }
    }
}

#[derive(Debug, Default)]
struct SiteMarks {
    list: SiteVisibility,
    front_matter: HashMap<WorkspacePath, bool>,
    error: Option<String>,
}

impl SiteMarks {
    fn load(session: &WorkspaceSession) -> Self {
        let (list, error) = match session.site_visibility() {
            Ok(list) => (list, None),
            Err(error) => (SiteVisibility::default(), Some(error.to_string())),
        };
        Self {
            list,
            front_matter: HashMap::new(),
            error,
        }
    }
}

// ── Lazy flattened tree model ────────────────────────────────────────────────

/// One visible flattened row in [`FilesTree`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FilesTreeRow {
    /// Directory entry metadata.
    pub entry: TreeEntry,
    /// Nesting depth (`0` for workspace root children).
    pub depth: usize,
    /// Whether this entry is an expanded directory.
    pub expanded: bool,
    /// Escaped virtual-row element key.
    pub row_key: String,
}

type Listings = HashMap<Option<WorkspacePath>, Vec<TreeEntry>>;

/// Lazy flattened folder tree over [`WorkspaceSession`].
///
/// Directories are listed only when expanded. Per-directory listings stay
/// cached so watcher batches (`apply_changes`) re-read only touched folders.
#[derive(Debug, Default)]
pub(crate) struct FilesTree {
    expanded: HashSet<WorkspacePath>,
    listings: Listings,
    rows: Vec<FilesTreeRow>,
    show_gitignored: bool,
    version: u64,
}

impl FilesTree {
    /// Creates an empty tree; call [`Self::refresh`] to populate the root.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Visible rows in flattened display order.
    #[must_use]
    pub(crate) fn rows(&self) -> &[FilesTreeRow] {
        &self.rows
    }

    /// Monotonic version bumped whenever the visible row sequence changes.
    #[must_use]
    pub(crate) fn version(&self) -> u64 {
        self.version
    }

    /// Whether the interactive tree currently displays Git-ignored entries.
    #[must_use]
    pub(crate) fn show_gitignored(&self) -> bool {
        self.show_gitignored
    }

    /// Sets `.gitignore` display visibility for this interactive tree only.
    pub(crate) fn set_show_gitignored(&mut self, show: bool, session: &WorkspaceSession) -> bool {
        if self.show_gitignored == show {
            return false;
        }
        self.show_gitignored = show;
        self.refresh(session);
        true
    }

    /// Whether `dir` is currently expanded.
    #[must_use]
    pub(crate) fn is_expanded(&self, dir: &WorkspacePath) -> bool {
        self.expanded.contains(dir)
    }

    /// Index of `path` in [`Self::rows`], if currently visible.
    #[must_use]
    pub(crate) fn row_index(&self, path: &WorkspacePath) -> Option<usize> {
        self.rows.iter().position(|row| &row.entry.path == path)
    }

    /// Expands or collapses `dir` and rebuilds the visible rows.
    pub(crate) fn toggle(&mut self, dir: &WorkspacePath, session: &WorkspaceSession) {
        if !self.expanded.remove(dir) {
            self.expanded.insert(dir.clone());
            self.listings.remove(&Some(dir.clone()));
        }
        self.rebuild(session);
    }

    /// Marks `dir` expanded without rebuilding; follow with [`Self::refresh`].
    pub(crate) fn expand(&mut self, dir: WorkspacePath) {
        self.expanded.insert(dir);
    }

    /// Marks `dir` and all of its ancestor directories expanded.
    pub(crate) fn expand_with_ancestors(&mut self, dir: &WorkspacePath) {
        let mut cursor = Some(dir.clone());
        while let Some(current) = cursor {
            cursor = current.parent();
            self.expanded.insert(current);
        }
    }

    /// Expands only collapsed ancestors of `path` (preserving all other open
    /// folders) and returns the row index of `path` if listed.
    pub(crate) fn reveal_path(
        &mut self,
        path: &WorkspacePath,
        session: &WorkspaceSession,
    ) -> Option<usize> {
        let mut collapsed = Vec::new();
        let mut parent = path.parent();
        while let Some(dir) = parent {
            parent = dir.parent();
            if !self.expanded.contains(&dir) {
                collapsed.push(dir);
            }
        }
        if !collapsed.is_empty() {
            self.expanded.extend(collapsed);
            self.refresh(session);
        }
        self.row_index(path)
    }

    /// Collapses every expanded directory and rebuilds root rows.
    pub(crate) fn collapse_all(&mut self, session: &WorkspaceSession) {
        self.expanded.clear();
        self.refresh(session);
    }

    /// Rebases all expanded directories from `from` to `to` and refreshes.
    pub(crate) fn path_renamed(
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

    /// Re-reads the root and every expanded directory from disk.
    pub(crate) fn refresh(&mut self, session: &WorkspaceSession) {
        self.listings.clear();
        self.rebuild(session);
        self.expanded.retain(|dir| {
            self.listings.contains_key(&Some(dir.clone()))
                || session
                    .list_dir_for_tree(Some(dir), self.show_gitignored)
                    .is_ok()
        });
    }

    /// Applies an incremental watcher batch, re-reading only touched folders.
    pub(crate) fn apply_changes(&mut self, changes: &FileChanges, session: &WorkspaceSession) {
        let FileChanges::Paths(paths) = changes else {
            if *changes == FileChanges::Rescan {
                self.refresh(session);
            }
            return;
        };
        self.listings.retain(|dir, _| {
            let holds_change = paths.iter().any(|changed| changed.parent() == *dir);
            let inside_change = dir.as_ref().is_some_and(|d| changes.affects(d));
            !holds_change && !inside_change
        });
        let gone: Vec<WorkspacePath> = self
            .expanded
            .iter()
            .filter(|dir| {
                changes.affects(dir)
                    && session
                        .list_dir_for_tree(Some(dir), self.show_gitignored)
                        .is_err()
            })
            .cloned()
            .collect();
        self.expanded
            .retain(|dir| !gone.iter().any(|g| dir.rebase(g, g).is_some()));
        self.rebuild(session);
    }

    fn rebuild(&mut self, session: &WorkspaceSession) {
        let mut rows = Vec::new();
        collect_rows(
            &self.expanded,
            &mut self.listings,
            session,
            self.show_gitignored,
            None,
            0,
            &mut rows,
        );
        self.rows = rows;
        self.version = self.version.wrapping_add(1);
    }
}

fn collect_rows(
    expanded: &HashSet<WorkspacePath>,
    listings: &mut Listings,
    session: &WorkspaceSession,
    show_gitignored: bool,
    dir: Option<&WorkspacePath>,
    depth: usize,
    rows: &mut Vec<FilesTreeRow>,
) {
    let key = dir.cloned();
    if !listings.contains_key(&key) {
        let Ok(entries) = session.list_dir_for_tree(dir, show_gitignored) else {
            return;
        };
        listings.insert(key.clone(), entries);
    }
    let entries = listings.get(&key).cloned().unwrap_or_default();
    for entry in entries {
        let open = entry.kind == EntryKind::Directory && expanded.contains(&entry.path);
        let path = entry.path.clone();
        rows.push(FilesTreeRow {
            row_key: row_key(&path),
            entry,
            depth,
            expanded: open,
        });
        if open {
            collect_rows(
                expanded,
                listings,
                session,
                show_gitignored,
                Some(&path),
                depth + 1,
                rows,
            );
        }
    }
}

// ── Pure keyboard navigation ─────────────────────────────────────────────────

/// Result of one keyboard navigation step over flattened tree rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Nav {
    /// Move selection to this visible row index.
    Select(usize),
    /// Expand or collapse the directory at this row index.
    Toggle(usize),
    /// Leave selection and expansion unchanged.
    Stay,
}

/// Previous visible row, or the last row when nothing is selected.
#[must_use]
pub(crate) fn nav_up(rows: &[FilesTreeRow], current: Option<usize>) -> Nav {
    match current {
        Some(0) => Nav::Stay,
        Some(index) => Nav::Select(index - 1),
        None => rows.len().checked_sub(1).map_or(Nav::Stay, Nav::Select),
    }
}

/// Next visible row, or the first row when nothing is selected.
#[must_use]
pub(crate) fn nav_down(rows: &[FilesTreeRow], current: Option<usize>) -> Nav {
    match current {
        Some(index) if index + 1 < rows.len() => Nav::Select(index + 1),
        Some(_) => Nav::Stay,
        None if rows.is_empty() => Nav::Stay,
        None => Nav::Select(0),
    }
}

/// Collapses an expanded directory, otherwise jumps to the parent row.
#[must_use]
pub(crate) fn nav_left(rows: &[FilesTreeRow], current: Option<usize>) -> Nav {
    let Some((index, row)) = current.and_then(|i| Some((i, rows.get(i)?))) else {
        return Nav::Stay;
    };
    if row.entry.kind == EntryKind::Directory && row.expanded {
        return Nav::Toggle(index);
    }
    rows[..index]
        .iter()
        .rposition(|candidate| candidate.depth < row.depth)
        .map_or(Nav::Stay, Nav::Select)
}

/// Expands a collapsed directory, otherwise moves into its first child.
#[must_use]
pub(crate) fn nav_right(rows: &[FilesTreeRow], current: Option<usize>) -> Nav {
    let Some((index, row)) = current.and_then(|i| Some((i, rows.get(i)?))) else {
        return Nav::Stay;
    };
    if row.entry.kind != EntryKind::Directory {
        return Nav::Stay;
    }
    if !row.expanded {
        return Nav::Toggle(index);
    }
    match rows.get(index + 1) {
        Some(next) if next.depth > row.depth => Nav::Select(index + 1),
        _ => Nav::Stay,
    }
}

/// Jumps to the first visible row.
#[must_use]
pub(crate) fn nav_home(rows: &[FilesTreeRow]) -> Nav {
    if rows.is_empty() {
        Nav::Stay
    } else {
        Nav::Select(0)
    }
}

/// Jumps to the last visible row.
#[must_use]
pub(crate) fn nav_end(rows: &[FilesTreeRow]) -> Nav {
    rows.len().checked_sub(1).map_or(Nav::Stay, Nav::Select)
}

// ── Modal dialogs & context menu state ───────────────────────────────────────

/// State for the Create Markdown File / Create Folder modal dialog.
#[derive(Clone, Debug)]
pub(crate) struct CreateDialogState {
    /// Entry kind being created.
    pub kind: CreateKind,
    /// Target directory (`None` is workspace root).
    pub directory: Option<WorkspacePath>,
    /// Live validation or workspace error message.
    pub error: Option<String>,
}

/// State for the Rename Entry modal dialog.
#[derive(Clone, Debug)]
pub(crate) struct RenameDialogState {
    /// Original entry path before rename.
    pub from: WorkspacePath,
    /// Exact changed-extension name approved by the first confirmation step.
    pub extension_approved: Option<String>,
    /// Live validation or workspace error message.
    pub error: Option<String>,
}

/// State for the explicit Incomplete Scan Confirmation dialog.
#[derive(Clone, Debug)]
pub(crate) struct IncompleteRenameState {
    /// Source entry path.
    pub from: WorkspacePath,
    /// Target workspace-relative path.
    pub relative: String,
    /// Unreadable Markdown files whose links will not be rewritten.
    pub skipped: Vec<PathBuf>,
}

/// One destination directory choice inside the Move-to-Folder picker dialog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MoveFolderOption {
    /// Destination directory (`None` is workspace root).
    pub target: Option<WorkspacePath>,
    /// Display label for the option.
    pub label: String,
    /// Refusal reason when this folder is self, current parent, or descendant.
    pub refusal: Option<MoveRefusal>,
}

/// State for the Move-to-Folder modal picker dialog.
#[derive(Clone, Debug)]
pub(crate) struct MoveDialogState {
    /// Entry being moved.
    pub from: WorkspacePath,
    /// All discovered workspace directories (root first).
    pub options: Vec<MoveFolderOption>,
    /// Indices into [`Self::options`] matching the current filter text.
    pub filtered: Vec<usize>,
    /// Highlighted index inside [`Self::filtered`].
    pub selected: usize,
    /// Validation or workspace error message.
    pub error: Option<String>,
}

/// State for the Move-to-Trash confirmation dialog.
#[derive(Clone, Debug)]
pub(crate) struct DeleteDialogState {
    /// Entry to move to the system trash.
    pub path: WorkspacePath,
}

/// Active modal dialog owned by [`FilesPanel`].
#[derive(Clone, Debug)]
pub(crate) enum FilesDialog {
    /// Create Markdown file or folder.
    Create(CreateDialogState),
    /// Rename entry with two-step extension warning and reference rewriting.
    Rename(RenameDialogState),
    /// Confirm proceeding when some Markdown files could not be scanned.
    IncompleteRename(IncompleteRenameState),
    /// Pick destination workspace folder for moving an entry.
    MoveToFolder(MoveDialogState),
    /// Confirm moving an entry to the system trash.
    Delete(DeleteDialogState),
}

/// Transient right-click context menu target and anchor point.
#[derive(Clone, Debug)]
pub(crate) struct ContextMenuState {
    /// Window-coordinate secondary press anchor.
    pub point: PointerPress,
    /// Clicked entry (`None` when right-clicking blank tree space).
    pub entry: Option<WorkspacePath>,
    /// Kind of [`Self::entry`], if present.
    pub entry_kind: Option<EntryKind>,
    /// Directory where New File / New Folder / Feishu Import create entries.
    pub directory: Option<WorkspacePath>,
}

// ── FilesPanel state & domain methods ────────────────────────────────────────

/// Complete Rune-native Files sidebar panel state.
pub(crate) struct FilesPanel {
    tree: FilesTree,
    workspace_label: String,
    active: Option<WorkspacePath>,
    selected: Option<WorkspacePath>,
    selected_kind: Option<EntryKind>,
    dirty_paths: HashSet<WorkspacePath>,
    site: SiteMarks,
    site_enabled: bool,
    row_hidden: HashMap<WorkspacePath, SiteReason>,
    context_menu: Option<ContextMenuState>,
    workspace_menu_open: bool,
    dialog: Option<FilesDialog>,
    dialog_input: TextEdit,
    drag_destination: Option<(Option<WorkspacePath>, bool)>,
    hover_expand: Option<(WorkspacePath, f64)>,
    error: Option<String>,
    /// Current navigation layout (`DrillDown` or classic `Tree`).
    nav_mode: FilesNavMode,
    /// Active directory focused in [`FilesNavMode::DrillDown`] (`None` = workspace root).
    focused_dir: Option<WorkspacePath>,
    /// Cached direct children of `focused_dir` (folders first, then files).
    scoped_entries: Vec<TreeEntry>,
    /// Bounded cache of extracted H1 / frontmatter titles for Markdown notes (zero I/O in `view()`).
    note_titles: HashMap<String, Option<String>>,
    /// Background channel delivering extracted H1/frontmatter titles off-thread.
    note_titles_rx: Option<std::sync::mpsc::Receiver<Vec<(String, Option<String>)>>>,
    /// Optional Rune waker waking `poll_all` when background note titles finish loading.
    waker: Option<rune::Waker>,
    /// Whether the top ★ Starred & Recent section is collapsed.
    quick_access_collapsed: bool,
}

impl FilesPanel {
    /// Creates the Files panel and loads the workspace root and site marks.
    #[must_use]
    pub(crate) fn new(session: &WorkspaceSession, site_publishing_enabled: bool) -> Self {
        Self::new_with_gitignore(session, site_publishing_enabled, false)
    }

    /// Creates the Files panel with an explicit initial `.gitignore` display mode,
    /// avoiding a duplicate startup directory scan when restoring persisted sessions.
    #[must_use]
    pub(crate) fn new_with_gitignore(
        session: &WorkspaceSession,
        site_publishing_enabled: bool,
        show_gitignored: bool,
    ) -> Self {
        let mut tree = FilesTree::new();
        tree.show_gitignored = show_gitignored;
        tree.refresh(session);
        let site = if site_publishing_enabled {
            SiteMarks::load(session)
        } else {
            SiteMarks::default()
        };
        let mut panel = Self {
            tree,
            workspace_label: workspace_name(session.root()),
            active: None,
            selected: None,
            selected_kind: None,
            dirty_paths: HashSet::new(),
            site,
            site_enabled: site_publishing_enabled,
            row_hidden: HashMap::new(),
            context_menu: None,
            workspace_menu_open: false,
            dialog: None,
            dialog_input: TextEdit::new(""),
            drag_destination: None,
            hover_expand: None,
            error: None,
            nav_mode: FilesNavMode::Tree,
            focused_dir: None,
            scoped_entries: Vec::new(),
            note_titles: HashMap::new(),
            note_titles_rx: None,
            waker: None,
            quick_access_collapsed: false,
        };
        panel.sync_open_documents(session);
        panel.rebuild_row_hidden(session);
        panel
    }

    /// Installs the Rune [`rune::Waker`] so off-thread Markdown title probes wake `poll_all`.
    pub(crate) fn install_waker(&mut self, waker: rune::Waker) {
        self.waker = Some(waker);
    }

    /// Drains any completed off-thread Markdown note-title batch, returning `true` when changed.
    pub(crate) fn poll_note_titles(&mut self) -> bool {
        let Some(rx) = &self.note_titles_rx else {
            return false;
        };
        let Ok(batch) = rx.try_recv() else {
            return false;
        };
        self.note_titles_rx = None;
        let mut changed = false;
        for (rel, title) in batch {
            if self.note_titles.insert(rel, title).flatten().is_none() {
                changed = true;
            } else {
                changed = true;
            }
        }
        changed
    }

    /// Current Files sidebar navigation mode (`DrillDown` or `Tree`).
    #[must_use]
    pub(crate) const fn nav_mode(&self) -> FilesNavMode {
        self.nav_mode
    }

    /// Switches between [`FilesNavMode::DrillDown`] and [`FilesNavMode::Tree`].
    pub(crate) fn set_nav_mode(&mut self, mode: FilesNavMode, session: &WorkspaceSession) {
        self.nav_mode = mode;
        if mode == FilesNavMode::DrillDown {
            self.reload_scoped_entries(session);
        }
    }

    /// Toggles between [`FilesNavMode::DrillDown`] and [`FilesNavMode::Tree`].
    pub(crate) fn toggle_nav_mode(&mut self, session: &WorkspaceSession) {
        let next = match self.nav_mode {
            FilesNavMode::DrillDown => FilesNavMode::Tree,
            FilesNavMode::Tree => FilesNavMode::DrillDown,
        };
        self.set_nav_mode(next, session);
    }

    /// Currently focused directory in [`FilesNavMode::DrillDown`] (`None` = root).
    #[must_use]
    pub(crate) fn focused_dir(&self) -> Option<&WorkspacePath> {
        self.focused_dir.as_ref()
    }

    /// Cached direct entries of the focused directory in [`FilesNavMode::DrillDown`].
    #[must_use]
    pub(crate) fn scoped_entries(&self) -> &[TreeEntry] {
        &self.scoped_entries
    }

    /// Cached extracted H1/frontmatter title for a workspace-relative Markdown path.
    #[must_use]
    pub(crate) fn cached_note_title(&self, rel: &str) -> Option<&str> {
        self.note_titles.get(rel).and_then(|v| v.as_deref())
    }

    /// Drills into `dir` (`None` = workspace root) in [`FilesNavMode::DrillDown`].
    pub(crate) fn drill_into(&mut self, dir: Option<WorkspacePath>, session: &WorkspaceSession) {
        self.focused_dir = dir;
        self.close_menus();
        self.reload_scoped_entries(session);
    }

    /// Steps up to the parent directory in [`FilesNavMode::DrillDown`].
    pub(crate) fn drill_up(&mut self, session: &WorkspaceSession) {
        let parent = self.focused_dir.as_ref().and_then(WorkspacePath::parent);
        self.drill_into(parent, session);
    }

    /// Toggles whether the ★ Starred & Recent quick-access strip is collapsed.
    pub(crate) fn toggle_quick_access(&mut self) {
        self.quick_access_collapsed = !self.quick_access_collapsed;
    }

    fn reload_scoped_entries(&mut self, session: &WorkspaceSession) {
        let mut entries = session
            .list_dir_for_tree(self.focused_dir.as_ref(), self.tree.show_gitignored())
            .unwrap_or_default();
        // If focused_dir no longer exists, fall back cleanly to workspace root.
        if entries.is_empty()
            && self.focused_dir.is_some()
            && self
                .focused_dir
                .as_ref()
                .is_some_and(|p| !session.absolute(p).is_dir())
        {
            self.focused_dir = None;
            entries = session
                .list_dir_for_tree(None, self.tree.show_gitignored())
                .unwrap_or_default();
        }
        // Populate bounded H1/frontmatter title cache for visible Markdown children off-thread
        // in live UI windows (zero main-thread file opens!).
        let mut to_probe: Vec<(String, PathBuf)> = Vec::new();
        for entry in &entries {
            if entry.kind == EntryKind::Markdown && to_probe.len() < 120 {
                let key = entry.path.as_str().to_owned();
                if !self.note_titles.contains_key(&key) {
                    to_probe.push((key, session.absolute(&entry.path)));
                }
            }
        }
        if !to_probe.is_empty() {
            if self.waker.is_some() && !(cfg!(test) || rune::is_headless()) {
                for (key, _) in &to_probe {
                    self.note_titles.insert(key.clone(), None);
                }
                let (tx, rx) = std::sync::mpsc::channel();
                self.note_titles_rx = Some(rx);
                let waker = self.waker.clone();
                let _ = rune::task::spawn("pica-files-note-titles", move || {
                    let results: Vec<(String, Option<String>)> = to_probe
                        .into_iter()
                        .map(|(k, abs)| (k, read_markdown_head_title(&abs)))
                        .collect();
                    let _ = tx.send(results);
                    if let Some(w) = waker {
                        w();
                    }
                });
            } else {
                for (key, abs) in to_probe {
                    self.note_titles.insert(key, read_markdown_head_title(&abs));
                }
            }
        }
        self.scoped_entries = entries;
    }

    /// Underlying lazy flattened tree model.
    #[must_use]
    pub(crate) fn tree(&self) -> &FilesTree {
        &self.tree
    }

    /// Visible flattened tree rows.
    #[must_use]
    pub(crate) fn rows(&self) -> &[FilesTreeRow] {
        self.tree.rows()
    }

    /// Whether `dir` is currently expanded.
    #[must_use]
    pub(crate) fn is_expanded(&self, dir: &WorkspacePath) -> bool {
        self.tree.is_expanded(dir)
    }

    /// Whether `.gitignore`-matched entries are shown in the interactive tree.
    #[must_use]
    pub(crate) fn show_gitignored(&self) -> bool {
        self.tree.show_gitignored()
    }

    /// Currently selected workspace entry, if any.
    #[must_use]
    pub(crate) fn selected_path(&self) -> Option<&WorkspacePath> {
        self.selected.as_ref()
    }

    /// Active document path highlighted in the tree, if any.
    #[must_use]
    pub(crate) fn active_path(&self) -> Option<&WorkspacePath> {
        self.active.as_ref()
    }

    /// Set of open workspace document paths with unsaved changes.
    #[must_use]
    pub(crate) fn dirty_paths(&self) -> &HashSet<WorkspacePath> {
        &self.dirty_paths
    }

    /// Replaces the dirty path set directly (for host-managed dirty tracking).
    pub(crate) fn set_dirty_paths(&mut self, dirty: HashSet<WorkspacePath>) {
        self.dirty_paths = dirty;
    }

    /// Active modal dialog, if open.
    #[must_use]
    pub(crate) fn dialog(&self) -> Option<&FilesDialog> {
        self.dialog.as_ref()
    }

    /// Current modal dialog input text (Create/Rename name or Move filter).
    #[must_use]
    pub(crate) fn dialog_input_text(&self) -> &str {
        &self.dialog_input.text
    }

    /// Mutable access to the modal dialog [`TextEdit`].
    pub(crate) fn dialog_input_mut(&mut self) -> &mut TextEdit {
        &mut self.dialog_input
    }

    /// Active context menu target, if open.
    #[must_use]
    pub(crate) fn context_menu(&self) -> Option<&ContextMenuState> {
        self.context_menu.as_ref()
    }

    /// Panel-level error banner text, if set.
    #[must_use]
    pub(crate) fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Clears the panel error banner.
    pub(crate) fn clear_error(&mut self) {
        self.error = None;
    }

    /// Banner text shown while `.pica-site.toml` fails to parse or cannot be read.
    #[must_use]
    pub(crate) fn site_config_error(&self) -> Option<String> {
        if !self.site_enabled {
            return None;
        }
        let message = self.site.error.clone()?;
        Some(i18n_text(
            "site_visibility.config_error",
            &[("message".to_owned(), message)],
            ".pica-site.toml cannot be read.",
        ))
    }

    /// Website-hidden reason cached for `path`, if hidden.
    #[must_use]
    pub(crate) fn site_reason(&self, path: &WorkspacePath) -> Option<&SiteReason> {
        self.row_hidden.get(path)
    }

    /// Syncs dirty flags and website-visibility marks against `session` and
    /// plugin activation state.
    pub(crate) fn sync_from_session(
        &mut self,
        session: &WorkspaceSession,
        site_publishing_enabled: bool,
    ) {
        let plugin_changed = self.site_enabled != site_publishing_enabled;
        self.site_enabled = site_publishing_enabled;
        if plugin_changed {
            self.reload_site_marks(session);
        }
        self.sync_open_documents(session);
        self.rebuild_row_hidden(session);
    }

    /// Highlights the active workspace file and selects it for `F2` rename.
    pub(crate) fn set_active(&mut self, path: Option<WorkspacePath>) {
        if let Some(p) = path.as_ref() {
            self.select_path(p);
        }
        self.active = path;
    }

    /// Highlights the active workspace file and, in [`FilesNavMode::DrillDown`],
    /// automatically scopes `focused_dir` to its parent folder so nested files
    /// opened via Quick Open, Breadcrumbs, or Search are immediately visible.
    pub(crate) fn set_active_in_session(
        &mut self,
        path: Option<WorkspacePath>,
        session: &WorkspaceSession,
    ) {
        if self.nav_mode == FilesNavMode::DrillDown
            && let Some(p) = path.as_ref()
        {
            let target_dir = p.parent();
            if self.focused_dir != target_dir {
                self.focused_dir = target_dir;
                self.reload_scoped_entries(session);
            }
        }
        self.set_active(path);
        self.rebuild_row_hidden(session);
    }

    /// Follows the active file: expands collapsed ancestors, selects it, and
    /// returns its visible row index so the host can scroll it into view.
    pub(crate) fn follow_active(
        &mut self,
        path: Option<&WorkspacePath>,
        session: &WorkspaceSession,
    ) -> Option<usize> {
        let path = path?;
        let index = self.tree.reveal_path(path, session)?;
        self.active = Some(path.clone());
        self.selected_kind = self.tree.rows().get(index).map(|row| row.entry.kind);
        self.selected = Some(path.clone());
        if self.nav_mode == FilesNavMode::DrillDown {
            let target_dir = if self.selected_kind == Some(EntryKind::Directory) {
                Some(path.clone())
            } else {
                path.parent()
            };
            if self.focused_dir != target_dir {
                self.focused_dir = target_dir;
                self.reload_scoped_entries(session);
            }
        }
        self.rebuild_row_hidden(session);
        Some(index)
    }

    /// Restores the `.gitignore` display preference without emitting an action.
    pub(crate) fn restore_gitignore_visibility(
        &mut self,
        show: bool,
        session: &WorkspaceSession,
    ) -> bool {
        let changed = self.tree.set_show_gitignored(show, session);
        if changed {
            if self.nav_mode == FilesNavMode::DrillDown {
                self.reload_scoped_entries(session);
            }
            self.rebuild_row_hidden(session);
        }
        changed
    }

    /// Toggles `.gitignore` entry visibility and returns the persistence action.
    pub(crate) fn toggle_gitignore_visibility(
        &mut self,
        session: &WorkspaceSession,
    ) -> Option<FilesAction> {
        let next = !self.tree.show_gitignored();
        if self.tree.set_show_gitignored(next, session) {
            if self.nav_mode == FilesNavMode::DrillDown {
                self.reload_scoped_entries(session);
            }
            self.rebuild_row_hidden(session);
            Some(FilesAction::GitIgnoreVisibilityChanged(next))
        } else {
            None
        }
    }

    /// Collapses every directory in the tree.
    pub(crate) fn collapse_all(&mut self, session: &WorkspaceSession) {
        self.tree.collapse_all(session);
        self.rebuild_row_hidden(session);
    }

    /// Re-reads the workspace tree, open dirty flags, and `.pica-site.toml`.
    pub(crate) fn refresh(&mut self, session: &WorkspaceSession) {
        self.workspace_label = workspace_name(session.root());
        self.tree.refresh(session);
        self.note_titles.clear();
        if self.nav_mode == FilesNavMode::DrillDown {
            self.reload_scoped_entries(session);
        }
        self.reload_site_marks(session);
        self.sync_open_documents(session);
        self.rebuild_row_hidden(session);
    }

    /// Applies an incremental watcher batch to the tree and site marks.
    pub(crate) fn refresh_changes(&mut self, changes: &FileChanges, session: &WorkspaceSession) {
        self.tree.apply_changes(changes, session);
        match changes {
            FileChanges::None => {}
            FileChanges::Rescan => self.note_titles.clear(),
            FileChanges::Paths(paths) => {
                for p in paths {
                    self.note_titles.remove(p.as_str());
                }
            }
        }
        if self.nav_mode == FilesNavMode::DrillDown {
            self.reload_scoped_entries(session);
        }
        self.reload_site_marks(session);
        self.sync_open_documents(session);
        self.rebuild_row_hidden(session);
    }

    /// Expands or collapses `dir` and updates row visibility marks.
    pub(crate) fn toggle_directory(&mut self, dir: &WorkspacePath, session: &WorkspaceSession) {
        self.context_menu = None;
        self.select_path(dir);
        self.tree.toggle(dir, session);
        self.rebuild_row_hidden(session);
    }

    /// Advances hover-to-expand on a collapsed folder during an internal drag.
    pub(crate) fn poll_hover_expand(&mut self, now_secs: f64, session: &WorkspaceSession) -> bool {
        let Some((dir, due)) = self.hover_expand.as_ref() else {
            return false;
        };
        if now_secs < *due {
            return false;
        }
        let dir = dir.clone();
        self.hover_expand = None;
        if !self.tree.is_expanded(&dir) {
            self.tree.toggle(&dir, session);
            self.rebuild_row_hidden(session);
            true
        } else {
            false
        }
    }

    /// Handles a pointer click on the row matching `path`.
    pub(crate) fn click_row(
        &mut self,
        path: &WorkspacePath,
        click_count: usize,
        gesture: FileOpenGesture,
        session: &WorkspaceSession,
    ) -> Option<FilesAction> {
        let open_action: Option<fn(String) -> FilesAction> = match (gesture, click_count) {
            (FileOpenGesture::Preview, 1) => Some(FilesAction::PreviewFile),
            (FileOpenGesture::Preview | FileOpenGesture::DoubleClick, 2)
            | (FileOpenGesture::SingleClick, 1) => Some(FilesAction::OpenFile),
            _ => None,
        };
        self.select_or_open(path, open_action, click_count == 1, session)
    }

    /// Activates `path` via keyboard (`Enter`): toggles folders, opens files.
    pub(crate) fn activate_row(
        &mut self,
        path: &WorkspacePath,
        session: &WorkspaceSession,
    ) -> Option<FilesAction> {
        let kind = self.kind_of(path)?;
        if kind == EntryKind::Directory {
            self.toggle_directory(path, session);
            None
        } else {
            self.select_or_open(path, Some(FilesAction::OpenFile), false, session)
        }
    }

    /// Opens the right-click context menu for a specific row.
    pub(crate) fn open_row_context_menu(&mut self, path: &WorkspacePath, point: PointerPress) {
        let Some(kind) = self.kind_of(path) else {
            return;
        };
        let directory = if kind == EntryKind::Directory {
            Some(path.clone())
        } else {
            path.parent()
        };
        self.selected = Some(path.clone());
        self.selected_kind = Some(kind);
        self.workspace_menu_open = false;
        self.context_menu = Some(ContextMenuState {
            point,
            entry: Some(path.clone()),
            entry_kind: Some(kind),
            directory,
        });
    }

    /// Opens the right-click context menu on blank space (focused directory or workspace root).
    pub(crate) fn open_root_context_menu(&mut self, point: PointerPress) {
        let dir = if self.nav_mode == FilesNavMode::DrillDown {
            self.focused_dir.clone()
        } else {
            None
        };
        self.selected = None;
        self.selected_kind = None;
        self.workspace_menu_open = false;
        self.context_menu = Some(ContextMenuState {
            point,
            entry: None,
            entry_kind: None,
            directory: dir,
        });
    }

    /// Closes any open context or toolbar menu.
    pub(crate) fn close_menus(&mut self) {
        self.context_menu = None;
        self.workspace_menu_open = false;
    }

    /// Closes any active modal dialog without mutating the filesystem.
    pub(crate) fn close_dialog(&mut self) {
        self.dialog = None;
        self.dialog_input = TextEdit::new("");
    }

    /// Handles a tree keyboard event (`Up`/`Down`/`Left`/`Right`/`Home`/`End`/
    /// `Enter`/`F2`/`Delete`/`Mod+Backspace`/`Escape`).
    ///
    /// Returns `(consumed, actions, scroll_to_row_key)`.
    pub(crate) fn handle_key(
        &mut self,
        event: &KeyEvent,
        gesture: FileOpenGesture,
        session: &WorkspaceSession,
    ) -> (bool, Vec<FilesAction>, Option<String>) {
        if self.dialog.is_some() {
            return (false, Vec::new(), None);
        }
        let plain = event.mods == Mods::default();
        let mod_backspace = event.key == Key::Backspace
            && (event.mods.cmd || event.mods.ctrl)
            && !event.mods.alt
            && !event.mods.shift;

        if self.nav_mode == FilesNavMode::DrillDown {
            return self.handle_key_drill_down(event, plain, mod_backspace, gesture, session);
        }

        match &event.key {
            Key::Up if plain => self.step_nav(
                nav_up(self.tree.rows(), self.selected_index()),
                true,
                gesture,
                session,
            ),
            Key::Down if plain => self.step_nav(
                nav_down(self.tree.rows(), self.selected_index()),
                true,
                gesture,
                session,
            ),
            Key::Left if plain => self.step_nav(
                nav_left(self.tree.rows(), self.selected_index()),
                false,
                gesture,
                session,
            ),
            Key::Right if plain => self.step_nav(
                nav_right(self.tree.rows(), self.selected_index()),
                false,
                gesture,
                session,
            ),
            Key::Home if plain => self.step_nav(nav_home(self.tree.rows()), true, gesture, session),
            Key::End if plain => self.step_nav(nav_end(self.tree.rows()), true, gesture, session),
            Key::Enter if plain => {
                if let Some(path) = self.selected_visible_path() {
                    let action = self.activate_row(&path, session);
                    (true, action.into_iter().collect(), None)
                } else {
                    (false, Vec::new(), None)
                }
            }
            Key::Function(2) if plain => {
                if self.selected.is_some() || self.active.is_some() {
                    self.start_rename_selected();
                    (true, Vec::new(), None)
                } else {
                    (false, Vec::new(), None)
                }
            }
            Key::Delete | Key::Backspace
                if (event.key == Key::Delete && plain) || mod_backspace =>
            {
                if let Some(path) = self.selected_visible_path() {
                    self.start_delete(path);
                    (true, Vec::new(), None)
                } else {
                    (false, Vec::new(), None)
                }
            }
            Key::Escape if plain => {
                if self.context_menu.is_some() || self.workspace_menu_open || self.error.is_some() {
                    self.close_menus();
                    self.error = None;
                    (true, Vec::new(), None)
                } else {
                    (false, Vec::new(), None)
                }
            }
            _ => (false, Vec::new(), None),
        }
    }

    fn handle_key_drill_down(
        &mut self,
        event: &KeyEvent,
        plain: bool,
        mod_backspace: bool,
        gesture: FileOpenGesture,
        session: &WorkspaceSession,
    ) -> (bool, Vec<FilesAction>, Option<String>) {
        let cur_idx = self.selected.as_ref().and_then(|sel| {
            self.scoped_entries
                .iter()
                .position(|entry| &entry.path == sel)
        });
        let select_scoped =
            |this: &mut Self, idx: usize| -> (bool, Vec<FilesAction>, Option<String>) {
                let Some(entry) = this.scoped_entries.get(idx).cloned() else {
                    return (false, Vec::new(), None);
                };
                this.selected = Some(entry.path.clone());
                this.selected_kind = Some(entry.kind);
                this.close_menus();
                let rk = row_key(&entry.path);
                let mut actions = Vec::new();
                if gesture == FileOpenGesture::Preview && entry.kind != EntryKind::Directory {
                    actions.push(FilesAction::PreviewFile(entry.path.as_str().to_owned()));
                }
                (true, actions, Some(rk))
            };

        match &event.key {
            Key::Up if plain => {
                if self.scoped_entries.is_empty() {
                    return (false, Vec::new(), None);
                }
                let next = match cur_idx {
                    Some(i) => i.saturating_sub(1),
                    None => self.scoped_entries.len() - 1,
                };
                select_scoped(self, next)
            }
            Key::Down if plain => {
                if self.scoped_entries.is_empty() {
                    return (false, Vec::new(), None);
                }
                let next = match cur_idx {
                    Some(i) => (i + 1).min(self.scoped_entries.len() - 1),
                    None => 0,
                };
                select_scoped(self, next)
            }
            Key::Home if plain => {
                if self.scoped_entries.is_empty() {
                    (false, Vec::new(), None)
                } else {
                    select_scoped(self, 0)
                }
            }
            Key::End if plain => {
                if self.scoped_entries.is_empty() {
                    (false, Vec::new(), None)
                } else {
                    select_scoped(self, self.scoped_entries.len() - 1)
                }
            }
            Key::Right if plain => {
                if let Some(idx) = cur_idx
                    && let Some(entry) = self.scoped_entries.get(idx).cloned()
                    && entry.kind == EntryKind::Directory
                {
                    self.drill_into(Some(entry.path), session);
                    if let Some(first) = self.scoped_entries.first().cloned() {
                        self.selected = Some(first.path.clone());
                        self.selected_kind = Some(first.kind);
                        return (true, Vec::new(), Some(row_key(&first.path)));
                    }
                    return (true, Vec::new(), None);
                }
                (false, Vec::new(), None)
            }
            Key::Left | Key::Backspace if plain && !mod_backspace => {
                if let Some(prev_dir) = self.focused_dir.clone() {
                    self.drill_up(session);
                    self.selected = Some(prev_dir.clone());
                    self.selected_kind = Some(EntryKind::Directory);
                    (true, Vec::new(), Some(row_key(&prev_dir)))
                } else {
                    (false, Vec::new(), None)
                }
            }
            Key::Enter if plain => {
                if let Some(idx) = cur_idx
                    && let Some(entry) = self.scoped_entries.get(idx).cloned()
                {
                    if entry.kind == EntryKind::Directory {
                        self.drill_into(Some(entry.path), session);
                        if let Some(first) = self.scoped_entries.first().cloned() {
                            self.selected = Some(first.path.clone());
                            self.selected_kind = Some(first.kind);
                        }
                        (true, Vec::new(), None)
                    } else {
                        (
                            true,
                            vec![FilesAction::OpenFile(entry.path.as_str().to_owned())],
                            None,
                        )
                    }
                } else {
                    (false, Vec::new(), None)
                }
            }
            Key::Function(2) if plain => {
                if self.selected.is_some() || self.active.is_some() {
                    self.start_rename_selected();
                    (true, Vec::new(), None)
                } else {
                    (false, Vec::new(), None)
                }
            }
            Key::Delete | Key::Backspace
                if (event.key == Key::Delete && plain) || mod_backspace =>
            {
                if let Some(idx) = cur_idx
                    && let Some(entry) = self.scoped_entries.get(idx).cloned()
                {
                    self.start_delete(entry.path);
                    (true, Vec::new(), None)
                } else {
                    (false, Vec::new(), None)
                }
            }
            Key::Escape if plain => {
                if self.context_menu.is_some() || self.workspace_menu_open || self.error.is_some() {
                    self.close_menus();
                    self.error = None;
                    (true, Vec::new(), None)
                } else {
                    (false, Vec::new(), None)
                }
            }
            _ => (false, Vec::new(), None),
        }
    }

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
        let directory = if self.nav_mode == FilesNavMode::DrillDown {
            self.focused_dir.clone()
        } else {
            self.selected.as_ref().and_then(|path| {
                if self.selected_kind == Some(EntryKind::Directory) {
                    Some(path.clone())
                } else {
                    path.parent()
                }
            })
        };
        self.start_create(kind, directory);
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
                    "rename",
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
                let msg = path_error("files.move_failed", "move", &pending.from, &error);
                self.error = Some(msg.clone());
                vec![FilesAction::ShowNotice(msg)]
            }
        }
    }

    // ── Move-to-Folder dialog & DnD move / external import ───────────────────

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
                let msg = path_error("files.move_failed", "move", from, &error);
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
                let msg = path_error("files.delete_failed", "delete", &delete.path, &error);
                self.close_dialog();
                self.error = Some(msg.clone());
                vec![FilesAction::ShowNotice(msg)]
            }
        }
    }

    // ── Website visibility toggle ────────────────────────────────────────────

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
                let message = i18n_text(
                    "site_visibility.write_failed",
                    &[("message".to_owned(), error.to_string())],
                    "The website list could not be saved.",
                );
                self.error = Some(message.clone());
                vec![FilesAction::ShowNotice(message)]
            }
        }
    }

    // ── Live dialog validation ───────────────────────────────────────────────

    /// Live-validates the active Create/Rename/Move dialog after text changes.
    /// Whether a Files modal dialog (New File, New Folder, Rename, Delete) is open.
    #[must_use]
    pub(crate) fn has_active_dialog(&self) -> bool {
        self.dialog.is_some()
    }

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
                                .map_err(|e| {
                                    path_error("files.rename_failed", "rename", &rename.from, &e)
                                })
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

    // ── Internal helpers ─────────────────────────────────────────────────────

    fn relocate_entry(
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

    fn step_nav(
        &mut self,
        step: Nav,
        preview: bool,
        gesture: FileOpenGesture,
        session: &WorkspaceSession,
    ) -> (bool, Vec<FilesAction>, Option<String>) {
        self.close_menus();
        match step {
            Nav::Select(index) => {
                let Some(row) = self.tree.rows().get(index).cloned() else {
                    return (false, Vec::new(), None);
                };
                self.select_path(&row.entry.path);
                let mut actions = Vec::new();
                if preview
                    && gesture == FileOpenGesture::Preview
                    && row.entry.kind != EntryKind::Directory
                {
                    actions.push(FilesAction::PreviewFile(row.entry.path.as_str().to_owned()));
                }
                (true, actions, Some(row.row_key))
            }
            Nav::Toggle(index) => {
                let Some(path) = self.tree.rows().get(index).map(|r| r.entry.path.clone()) else {
                    return (false, Vec::new(), None);
                };
                self.tree.toggle(&path, session);
                self.rebuild_row_hidden(session);
                (true, Vec::new(), None)
            }
            Nav::Stay => (true, Vec::new(), None),
        }
    }

    fn select_or_open(
        &mut self,
        path: &WorkspacePath,
        open_file: Option<fn(String) -> FilesAction>,
        browse_folder: bool,
        session: &WorkspaceSession,
    ) -> Option<FilesAction> {
        let row = self
            .tree
            .rows()
            .iter()
            .find(|r| &r.entry.path == path)?
            .clone();
        self.selected = Some(row.entry.path.clone());
        self.selected_kind = Some(row.entry.kind);
        self.close_menus();
        match row.entry.kind {
            EntryKind::Directory if browse_folder => {
                if !row.expanded {
                    self.tree.toggle(&row.entry.path, session);
                    self.rebuild_row_hidden(session);
                }
                Some(FilesAction::OpenFolderBrowser(Some(
                    row.entry.path.as_str().to_owned(),
                )))
            }
            EntryKind::Markdown | EntryKind::Pdf | EntryKind::Other => {
                open_file.map(|make| make(row.entry.path.as_str().to_owned()))
            }
            EntryKind::Directory => None,
        }
    }

    fn select_path(&mut self, path: &WorkspacePath) {
        self.selected_kind = self.kind_of(path);
        self.selected = Some(path.clone());
    }

    fn kind_of(&self, path: &WorkspacePath) -> Option<EntryKind> {
        self.scoped_entries
            .iter()
            .find(|e| &e.path == path)
            .map(|e| e.kind)
            .or_else(|| {
                self.tree
                    .rows()
                    .iter()
                    .find(|row| &row.entry.path == path)
                    .map(|row| row.entry.kind)
            })
    }

    fn selected_index(&self) -> Option<usize> {
        self.selected.as_ref().and_then(|s| self.tree.row_index(s))
    }

    fn selected_visible_path(&self) -> Option<WorkspacePath> {
        let index = self.selected_index()?;
        self.tree.rows().get(index).map(|r| r.entry.path.clone())
    }

    fn set_dialog_error(&mut self, error: Option<String>) {
        match self.dialog.as_mut() {
            Some(FilesDialog::Create(s)) => s.error = error,
            Some(FilesDialog::Rename(s)) => s.error = error,
            Some(FilesDialog::MoveToFolder(s)) => s.error = error,
            _ => {}
        }
    }

    fn reload_site_marks(&mut self, session: &WorkspaceSession) {
        self.site = if self.site_enabled {
            SiteMarks::load(session)
        } else {
            SiteMarks::default()
        };
    }

    pub(crate) fn sync_open_documents(&mut self, session: &WorkspaceSession) {
        self.dirty_paths.clear();
        for (id, path) in session.open_documents() {
            if session.document(id).is_some_and(|doc| doc.is_dirty()) {
                self.dirty_paths.insert(path.clone());
            }
        }
    }

    fn compute_site_reason(
        &mut self,
        session: &WorkspaceSession,
        path: &WorkspacePath,
        kind: EntryKind,
    ) -> Option<SiteReason> {
        if !self.site_enabled {
            return None;
        }
        let front_matter = if kind == EntryKind::Markdown {
            session
                .open_documents()
                .find(|(_, p)| *p == path)
                .and_then(|(id, _)| session.document(id))
                .map(|doc| page_hidden_by_front_matter(doc.syntax(), doc.text()))
                .unwrap_or_else(|| {
                    *self
                        .site
                        .front_matter
                        .entry(path.clone())
                        .or_insert_with(|| session.front_matter_hides(path))
                })
        } else {
            false
        };
        SiteReason::of(&self.site.list, path.as_str(), front_matter)
    }

    fn rebuild_row_hidden(&mut self, session: &WorkspaceSession) {
        self.row_hidden.clear();
        if !self.site_enabled {
            return;
        }
        let open_fm: HashMap<WorkspacePath, bool> = session
            .open_documents()
            .filter_map(|(id, path)| {
                let doc = session.document(id)?;
                Some((
                    path.clone(),
                    page_hidden_by_front_matter(doc.syntax(), doc.text()),
                ))
            })
            .collect();
        let mut entries: Vec<(WorkspacePath, EntryKind)> = self
            .tree
            .rows()
            .iter()
            .map(|r| (r.entry.path.clone(), r.entry.kind))
            .collect();
        for entry in &self.scoped_entries {
            if !entries.iter().any(|(p, _)| p == &entry.path) {
                entries.push((entry.path.clone(), entry.kind));
            }
        }
        for (path, kind) in entries {
            let front_matter = if kind == EntryKind::Markdown {
                open_fm.get(&path).copied().unwrap_or_else(|| {
                    *self
                        .site
                        .front_matter
                        .entry(path.clone())
                        .or_insert_with(|| session.front_matter_hides(&path))
                })
            } else {
                false
            };
            if let Some(reason) = SiteReason::of(&self.site.list, path.as_str(), front_matter) {
                self.row_hidden.insert(path, reason);
            }
        }
    }
}

fn collect_move_folders(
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

// ── Rune view & overlays ─────────────────────────────────────────────────────

/// View configuration passed to [`view`].
#[derive(Clone, Debug)]
pub(crate) struct FilesViewConfig {
    /// Active workbench color/typography tokens.
    pub theme: WorkbenchTheme,
    /// Active official plugin enablement flags.
    pub plugins: PluginSettings,
    /// User file-open click gesture setting.
    pub open_gesture: FileOpenGesture,
    /// Persisted starred Markdown note relative paths for the active workspace.
    pub pinned_notes: Vec<String>,
    /// Up to 5 recently edited workspace Markdown notes `(rel_path, title)`.
    pub recent_notes: Vec<(String, String)>,
}

fn read_markdown_head_title(path: &Path) -> Option<String> {
    use std::io::Read as _;
    let mut file = std::fs::File::open(path).ok()?;
    let mut buf = [0u8; 2048];
    let n = file.read(&mut buf).ok()?;
    let head = String::from_utf8_lossy(&buf[..n]);
    pica_workspace::extract_markdown_title(&head)
}

trait EditHook<S>:
    for<'a> Fn(&'a mut S) -> (&'a mut FilesPanel, &'a mut WorkspaceSession) + Clone + 'static
{
}
impl<S, F> EditHook<S> for F where
    F: for<'a> Fn(&'a mut S) -> (&'a mut FilesPanel, &'a mut WorkspaceSession) + Clone + 'static
{
}

trait ActionHook<S>: Fn(&mut S, FilesAction, &mut Tx) + Clone + 'static {}
impl<S, F> ActionHook<S> for F where F: Fn(&mut S, FilesAction, &mut Tx) + Clone + 'static {}

struct PanelHooks<S, E, A> {
    edit: E,
    on_action: A,
    _state: PhantomData<fn(&mut S)>,
}

impl<S, E: Clone, A: Clone> Clone for PanelHooks<S, E, A> {
    fn clone(&self) -> Self {
        Self {
            edit: self.edit.clone(),
            on_action: self.on_action.clone(),
            _state: PhantomData,
        }
    }
}

impl<S: 'static, E: EditHook<S>, A: ActionHook<S>> PanelHooks<S, E, A> {
    fn new(edit: E, on_action: A) -> Self {
        Self {
            edit,
            on_action,
            _state: PhantomData,
        }
    }

    fn run_actions(
        &self,
        state: &mut S,
        tx: &mut Tx,
        mutate: impl FnOnce(&mut FilesPanel, &mut WorkspaceSession) -> Vec<FilesAction>,
    ) {
        let actions = {
            let (p, ws) = (self.edit)(state);
            mutate(p, ws)
        };
        for action in actions {
            (self.on_action)(state, action, tx);
        }
    }

    fn close_dialog_cb(&self) -> impl Fn(&mut S) + Clone + 'static {
        let edit = self.edit.clone();
        move |s: &mut S| edit(s).0.close_dialog()
    }

    fn action_item(&self, label: String, action: FilesAction) -> MenuItem {
        let hooks = self.clone();
        MenuItem::new(label).on_select_tx(move |s: &mut S, tx| {
            (hooks.edit)(s).0.close_menus();
            (hooks.on_action)(s, action.clone(), tx);
        })
    }

    fn dialog_input(
        &self,
        panel: &FilesPanel,
        theme: WorkbenchTheme,
        key: &'static str,
        mode: InputMode,
        placeholder: String,
        on_change: fn(&mut FilesPanel, &WorkspaceSession),
    ) -> El {
        let ed_in = self.edit.clone();
        let ed_chg = self.edit.clone();
        text_input(&panel.dialog_input, theme.ui)
            .key(key)
            .single_line()
            .input_mode(mode)
            .placeholder(placeholder, theme.muted)
            .color(theme.ink)
            .caret(theme.accent, theme.selection)
            .autofocus()
            .w_full()
            .px(10.0)
            .py(8.0)
            .radius(6.0)
            .fill(theme.paper)
            .border(1.0, focus_color(theme))
            .on_edit(move |s: &mut S| &mut ed_in(s).0.dialog_input)
            .on_input_change(move |s: &mut S, _tx| {
                let (p, ws) = ed_chg(s);
                on_change(p, ws);
            })
    }

    fn dialog_footer(
        &self,
        kit: &Kit,
        confirm_label: String,
        variant: ButtonVariant,
        disabled: bool,
        on_confirm: fn(&mut FilesPanel, &mut WorkspaceSession) -> Vec<FilesAction>,
    ) -> El {
        let hooks = self.clone();
        row()
            .gap(8.0)
            .child(
                Button::new(tr("files.cancel"))
                    .variant(ButtonVariant::Neutral)
                    .on_press::<S>(self.close_dialog_cb())
                    .build(kit),
            )
            .child(
                Button::new(confirm_label)
                    .variant(variant)
                    .disabled(disabled)
                    .on_press_tx(move |s: &mut S, tx| hooks.run_actions(s, tx, on_confirm))
                    .build(kit),
            )
    }
}

fn error_banner(key: &'static str, message: impl Into<String>, theme: WorkbenchTheme) -> El {
    col()
        .key(key)
        .w_full()
        .min_w(0.0)
        .px(10.0)
        .py(6.0)
        .fill(theme.error.alpha(if theme.dark { 0.15 } else { 0.09 }))
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.error.alpha(0.32))
        .child(
            text(message)
                .font(theme.detail)
                .color(theme.error)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere(),
        )
}

/// Renders the complete Rune-native Files sidebar panel: toolbar, error
/// banners, virtualized `El::virtual_rows` tree, frosted context menu,
/// Workspace Actions menu, and modal dialogs.
pub(crate) fn view<S: 'static>(
    panel: &FilesPanel,
    config: FilesViewConfig,
    overlays: &mut Vec<El>,
    read_panel: impl for<'a> Fn(&'a S) -> Option<&'a FilesPanel> + Clone + 'static,
    edit: impl for<'a> Fn(&'a mut S) -> (&'a mut FilesPanel, &'a mut WorkspaceSession) + Clone + 'static,
    on_action: impl Fn(&mut S, FilesAction, &mut Tx) + Clone + 'static,
) -> El {
    let theme = config.theme;
    let kit = theme.kit();
    let hooks = PanelHooks::new(edit, on_action);
    let toolbar = build_toolbar(panel, &config, &kit, overlays, &hooks);
    let tree_region = build_tree_region(panel, &config, &kit, overlays, read_panel, &hooks);
    build_active_dialog(panel, &config, &kit, overlays, &hooks);

    let mut root = col()
        .key(FILES_PANEL_KEY)
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(toolbar);
    if let Some(site_err) = panel.site_config_error() {
        root = root.child(error_banner(FILES_SITE_CONFIG_ERROR_KEY, site_err, theme));
    }
    if let Some(err) = panel.error() {
        root = root.child(error_banner(FILES_ERROR_BANNER_KEY, err, theme));
    }
    root.child(tree_region)
}

fn build_toolbar<S: 'static, E: EditHook<S>, A: ActionHook<S>>(
    panel: &FilesPanel,
    config: &FilesViewConfig,
    kit: &Kit,
    overlays: &mut Vec<El>,
    hooks: &PanelHooks<S, E, A>,
) -> El {
    let theme = config.theme;
    let show_gitignored = panel.show_gitignored();
    let ignore_icon = if show_gitignored {
        &glyphs::EYE_OFF
    } else {
        &glyphs::EYE
    };
    let ignore_tip = tr(if show_gitignored {
        "files.hide_gitignored"
    } else {
        "files.show_gitignored"
    });

    let root_entry = if let Some((target, valid)) = &panel.drag_destination {
        let target_str = target
            .as_ref()
            .map_or_else(|| tr("files.workspace_root"), ToString::to_string);
        let label = i18n_text(
            if *valid {
                "workbench.drop_into"
            } else {
                "workbench.invalid_drop"
            },
            &[("path".to_owned(), target_str.clone())],
            &target_str,
        );
        el().key("files-drop-label")
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .child(
                text(label)
                    .font(theme.detail)
                    .color(if *valid { theme.accent } else { theme.error })
                    .truncate(),
            )
    } else {
        let act = hooks.on_action.clone();
        row()
            .key(FILES_WORKSPACE_ROOT_KEY)
            .role("button")
            .label(panel.workspace_label.clone())
            .help(tr("folders.browse"))
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .h(24.0)
            .px(6.0)
            .gap(5.0)
            .items_center()
            .radius(5.0)
            .cursor(Cursor::Pointer)
            .hover_fill(theme.hover)
            .on_press_tx(move |s: &mut S, tx| act(s, FilesAction::OpenFolderBrowser(None), tx))
            .child(
                icon(&glyphs::FOLDER_OPEN, 13.0)
                    .color(theme.muted)
                    .a11y_hidden(),
            )
            .child(
                text(&panel.workspace_label)
                    .font(theme.tree_header_font())
                    .color(theme.ink)
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .truncate(),
            )
    };

    let ed_new = hooks.edit.clone();
    let new_note_btn = IconButton::new(&ICON_FILE_PLUS)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label(tr("files.new_file"))
        .help(tr("files.new_file"))
        .on_press_tx(move |s: &mut S, tx| {
            ed_new(s)
                .0
                .start_create_in_selection(CreateKind::MarkdownFile);
            tx.focus_when_shown(FILES_DIALOG_INPUT_KEY, false);
        })
        .build(kit)
        .key(FILES_NEW_NOTE_KEY);

    let git_hooks = hooks.clone();
    let gitignore_btn = IconButton::new(ignore_icon)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label(ignore_tip.clone())
        .help(ignore_tip)
        .pressed(show_gitignored)
        .on_press_tx(move |s: &mut S, tx| {
            git_hooks.run_actions(s, tx, |p, ws| {
                p.toggle_gitignore_visibility(ws).into_iter().collect()
            });
        })
        .build(kit)
        .key(FILES_GITIGNORE_TOGGLE_KEY);

    let ed_nav = hooks.edit.clone();
    let is_drill = panel.nav_mode == FilesNavMode::DrillDown;
    let nav_tip = tr(if is_drill {
        "files.nav_tree"
    } else {
        "files.nav_drill_down"
    });
    let nav_mode_btn = IconButton::new(if is_drill {
        &ICON_TREE_MODE
    } else {
        &ICON_DRILL_MODE
    })
    .variant(IconButtonVariant::GhostMuted)
    .control_size(ControlSize::Small)
    .label(nav_tip.clone())
    .help(nav_tip)
    .pressed(is_drill)
    .on_press(move |s: &mut S| {
        let (p, ws) = ed_nav(s);
        p.toggle_nav_mode(ws);
    })
    .build(kit)
    .key(FILES_NAV_MODE_TOGGLE_KEY);

    let workspace_menu = build_workspace_menu(panel, config, kit, overlays, hooks);

    row()
        .key("files-toolbar")
        .w_full()
        .h(34.0)
        .px(10.0)
        .gap(6.0)
        .items_center()
        .justify_between()
        .child(root_entry)
        .child(
            row()
                .items_center()
                .gap(2.0)
                .child(nav_mode_btn)
                .child(new_note_btn)
                .child(gitignore_btn)
                .child(workspace_menu),
        )
}

fn build_workspace_menu<S: 'static, E: EditHook<S>, A: ActionHook<S>>(
    panel: &FilesPanel,
    config: &FilesViewConfig,
    kit: &Kit,
    overlays: &mut Vec<El>,
    hooks: &PanelHooks<S, E, A>,
) -> El {
    let theme = config.theme;
    let frosted_fill = theme.raised.alpha(if theme.dark { 0.90 } else { 0.94 });
    let ed_trig = hooks.edit.clone();
    let trigger = IconButton::new(&ICON_ELLIPSIS)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label(tr("site_publish.workspace_actions"))
        .help(tr("site_publish.workspace_actions"))
        .expanded(panel.workspace_menu_open)
        .on_press(move |s: &mut S| {
            let p = ed_trig(s).0;
            p.context_menu = None;
            p.workspace_menu_open = !p.workspace_menu_open;
        })
        .build(kit);

    let ed_close = hooks.edit.clone();
    let mut menu = Menu::new(FILES_WORKSPACE_MENU_KEY)
        .label(tr("site_publish.workspace_actions"))
        .trigger(trigger)
        .open(panel.workspace_menu_open)
        .placement(Placement::BottomEnd)
        .min_width(210.0)
        .backdrop_blur(14.0)
        .surface_fill(frosted_fill)
        .on_close(move |s: &mut S| ed_close(s).0.workspace_menu_open = false);

    menu = append_create_items(menu, None, hooks);
    menu = append_workspace_plugin_items(menu, &config.plugins, None, hooks);

    let ed_collapse = hooks.edit.clone();
    let ed_refresh = hooks.edit.clone();
    menu = menu
        .separator()
        .item(
            MenuItem::new(tr("files.collapse_all")).on_select(move |s: &mut S| {
                let (p, ws) = ed_collapse(s);
                p.workspace_menu_open = false;
                p.collapse_all(ws);
            }),
        )
        .item(
            MenuItem::new(tr("files.refresh")).on_select(move |s: &mut S| {
                let (p, ws) = ed_refresh(s);
                p.workspace_menu_open = false;
                p.refresh(ws);
            }),
        )
        .item(hooks.action_item(
            tr("workspace_clean.menu_item"),
            FilesAction::CleanEmptyFolders,
        ));

    if let Some(selected) = panel.selected.clone() {
        let ed_move = hooks.edit.clone();
        menu = menu
            .separator()
            .item(MenuItem::new(tr("files.move_selected_to")).on_select_tx(
                move |s: &mut S, tx| {
                    let (p, ws) = ed_move(s);
                    p.workspace_menu_open = false;
                    p.start_move_dialog(selected.clone(), ws);
                    tx.focus_when_shown(FILES_MOVE_FILTER_KEY, false);
                },
            ));
    }

    menu.build(kit, overlays).w_full().grow(1.0).min_h(0.0)
}

fn build_tree_region<S: 'static, E: EditHook<S>, A: ActionHook<S>>(
    panel: &FilesPanel,
    config: &FilesViewConfig,
    kit: &Kit,
    overlays: &mut Vec<El>,
    read_panel: impl for<'a> Fn(&'a S) -> Option<&'a FilesPanel> + Clone + 'static,
    hooks: &PanelHooks<S, E, A>,
) -> El {
    let theme = config.theme;
    let row_count = panel.tree.rows().len();
    let selected_row_key = panel
        .selected
        .as_ref()
        .filter(|p| panel.tree.row_index(p).is_some())
        .map(row_key);

    let list_el = if panel.nav_mode == FilesNavMode::DrillDown {
        build_drill_down_list(panel, config, hooks)
    } else if row_count == 0 {
        col()
            .key("files-empty")
            .w_full()
            .min_w(0.0)
            .px(12.0)
            .py(18.0)
            .child(
                text(tr("files.open_file"))
                    .font(theme.detail)
                    .color(theme.muted)
                    .w_full()
                    .min_w(0.0)
                    .wrap_anywhere(),
            )
    } else {
        let read_key = read_panel.clone();
        let cfg = config.clone();
        let row_hooks = hooks.clone();
        col()
            .key(FILES_TREE_LIST_KEY)
            .w_full()
            .px(4.0)
            .py(4.0)
            .growth(GrowthSpec::default())
            .virtual_rows(
                row_count,
                ROW_HEIGHT,
                move |state: &S, index: usize| {
                    read_key(state)
                        .and_then(|p| p.tree.rows().get(index))
                        .map_or(Cow::Borrowed(""), |r| Cow::Borrowed(r.row_key.as_str()))
                },
                move |state: &S, index: usize| {
                    let Some(p) = read_panel(state) else {
                        return el().h(ROW_HEIGHT);
                    };
                    let Some(r) = p.tree.rows().get(index) else {
                        return el().h(ROW_HEIGHT);
                    };
                    build_tree_row(p, r, &cfg, &row_hooks)
                },
            )
            .virtual_rows_version(panel.tree.version())
            .reveal_selected(true)
            .virtual_selected_row(selected_row_key.as_deref())
    };

    let quick_access = build_quick_access_section(panel, config, hooks);

    let root_drop_state = panel
        .drag_destination
        .as_ref()
        .filter(|(target, _)| target.is_none())
        .map(|(_, valid)| *valid);

    let key_hooks = hooks.clone();
    let gesture = config.open_gesture;
    let ed_sec = hooks.edit.clone();
    let ed_hover = hooks.edit.clone();
    let drop_hooks = hooks.clone();
    let ed_ext_hover = hooks.edit.clone();
    let ext_drop_hooks = hooks.clone();

    let viewport = col()
        .key(FILES_TREE_SCROLL_KEY)
        .role("tree")
        .label(tr("panels.files"))
        .focusable(true)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .fill(match root_drop_state {
            Some(true) => theme.accent.alpha(0.08),
            Some(false) => theme.error.alpha(0.08),
            None => Color::TRANSPARENT,
        })
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .scroll_edge_fade(12.0)
        .on_key(move |state: &mut S, ev: &KeyEvent, tx: &mut Tx| {
            let (consumed, actions, scroll_key, focus_key) = {
                let (p, ws) = (key_hooks.edit)(state);
                let (c, acts, sk) = p.handle_key(ev, gesture, ws);
                let fk = match p.dialog.as_ref() {
                    Some(FilesDialog::Create(_) | FilesDialog::Rename(_)) => {
                        Some(FILES_DIALOG_INPUT_KEY)
                    }
                    Some(FilesDialog::MoveToFolder(_)) => Some(FILES_MOVE_FILTER_KEY),
                    _ => None,
                };
                (c, acts, sk, fk)
            };
            if let Some(rk) = scroll_key {
                tx.scroll_into_view_in(FILES_TREE_SCROLL_KEY, rk);
            }
            if let Some(fk) = focus_key {
                tx.focus_when_shown(fk, false);
            }
            for action in actions {
                (key_hooks.on_action)(state, action, tx);
            }
            consumed
        })
        .on_secondary_press(move |s: &mut S, point, _tx| {
            ed_sec(s).0.open_root_context_menu(point);
        })
        .accepts_payload(|_s: &S, payload: &DragPayload| {
            payload.downcast_ref::<DraggedEntry>().is_some()
        })
        .on_payload_hover(move |s: &mut S, hover: &PayloadHover, tx| {
            let p = ed_hover(s).0;
            if hover.left() {
                if p.drag_destination
                    .as_ref()
                    .is_some_and(|(t, _)| t.is_none())
                {
                    p.drag_destination = None;
                }
                p.hover_expand = None;
                tx.cancel_wake(HOVER_EXPAND_WAKE_KEY);
            } else {
                let valid = hover
                    .downcast_ref::<DraggedEntry>()
                    .is_some_and(|e| move_plan(&e.path, None).is_ok());
                p.drag_destination = Some((None, valid));
            }
        })
        .on_payload_drop(move |s: &mut S, payload: &DragPayload, _pt, tx| {
            if let Some(dragged) = payload.downcast_ref::<DraggedEntry>().cloned() {
                drop_hooks.run_actions(s, tx, |p, ws| {
                    let target = if p.nav_mode == FilesNavMode::DrillDown {
                        p.focused_dir.clone()
                    } else {
                        None
                    };
                    p.move_entry(ws, &dragged.path, target.as_ref())
                });
            }
        })
        .on_drop_hover(move |s: &mut S, over: bool, _tx| {
            let p = ed_ext_hover(s).0;
            if over {
                let target = if p.nav_mode == FilesNavMode::DrillDown {
                    p.focused_dir.clone()
                } else {
                    None
                };
                p.drag_destination = Some((target, true));
            } else {
                p.drag_destination = None;
            }
        })
        .on_drop_files(move |s: &mut S, files: &[PathBuf], tx| {
            ext_drop_hooks.run_actions(s, tx, |p, ws| {
                let target = if p.nav_mode == FilesNavMode::DrillDown {
                    p.focused_dir.clone()
                } else {
                    None
                };
                p.import_external(ws, files, target.as_ref())
            });
        })
        .child(quick_access)
        .child(list_el)
        .scroll_bar(kit)
        .w_full()
        .grow(1.0)
        .min_h(0.0);

    build_context_menu(panel, config, kit, overlays, viewport, hooks)
}

fn build_quick_access_section<S: 'static, E: EditHook<S>, A: ActionHook<S>>(
    panel: &FilesPanel,
    config: &FilesViewConfig,
    hooks: &PanelHooks<S, E, A>,
) -> El {
    let theme = config.theme;
    // Keep a strict single source of truth: Recently Edited lives on the Empty
    // Workspace Stage and Quick Open, while the Files sidebar shows a dedicated
    // ★ Starred strip once the user pins favorite notes.
    if config.pinned_notes.is_empty() {
        return el().key("files-quick-access-empty");
    }

    let ed_toggle = hooks.edit.clone();
    let header_title = tr("files.starred_section");

    let mut section = col()
        .key("files-quick-access")
        .w_full()
        .min_w(0.0)
        .px(6.0)
        .pt(4.0)
        .pb(6.0)
        .gap(2.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.45))
        .child(
            row()
                .key("files-quick-access-toggle")
                .role("button")
                .label(header_title.clone())
                .focusable(true)
                .w_full()
                .h(22.0)
                .px(6.0)
                .gap(5.0)
                .items_center()
                .radius(4.0)
                .cursor(Cursor::Pointer)
                .hover_fill(theme.hover)
                .on_press(move |s: &mut S| {
                    ed_toggle(s).0.toggle_quick_access();
                })
                .child(
                    text(if panel.quick_access_collapsed {
                        "▸"
                    } else {
                        "▾"
                    })
                    .font(rune::TextStyle::new(10.0, 500.0).lh(12.0))
                    .color(theme.muted)
                    .a11y_hidden(),
                )
                .child(
                    text(header_title)
                        .font(rune::TextStyle::new(11.0, 600.0).lh(14.0))
                        .color(theme.muted)
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0)
                        .a11y_hidden(),
                ),
        );

    if panel.quick_access_collapsed {
        return section;
    }

    for (idx, rel) in config.pinned_notes.iter().enumerate() {
        let title = panel
            .cached_note_title(rel)
            .map(str::to_owned)
            .or_else(|| {
                config
                    .recent_notes
                    .iter()
                    .find(|(p, _)| p == rel)
                    .map(|(_, t)| t.clone())
            })
            .unwrap_or_else(|| {
                Path::new(rel)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or(rel)
                    .to_owned()
            });
        let is_active = panel.active.as_ref().is_some_and(|a| a.as_str() == rel);
        let open_rel = rel.clone();
        let star_rel = rel.clone();
        let act_open = hooks.on_action.clone();
        let act_star = hooks.on_action.clone();
        section = section.child(
            row()
                .key(format!("files-starred-{idx}"))
                .role("button")
                .label(title.clone())
                .help(rel.clone())
                .focusable(true)
                .w_full()
                .min_w(0.0)
                .h(25.0)
                .px(6.0)
                .gap(5.0)
                .items_center()
                .radius(5.0)
                .cursor(Cursor::Pointer)
                .fill(if is_active {
                    theme.active_tab
                } else {
                    Color::TRANSPARENT
                })
                .hover_fill(theme.hover)
                .on_press_tx(move |s: &mut S, tx| {
                    act_open(s, FilesAction::OpenFile(open_rel.clone()), tx);
                })
                .child(
                    row()
                        .key(format!("files-starred-unpin-{idx}"))
                        .role("button")
                        .label(tr("files.unstar_note"))
                        .size(16.0, 16.0)
                        .center()
                        .radius(3.0)
                        .cursor(Cursor::Pointer)
                        .on_press_tx(move |s: &mut S, tx| {
                            act_star(s, FilesAction::ToggleStar(star_rel.clone()), tx);
                        })
                        .child(
                            text("★")
                                .font(rune::TextStyle::new(11.0, 500.0).lh(14.0))
                                .color(theme.accent)
                                .a11y_hidden(),
                        ),
                )
                .child(
                    text(title)
                        .font(theme.tree_row_font(is_active))
                        .color(if is_active {
                            theme.ink
                        } else {
                            theme.ink.alpha(0.84)
                        })
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0)
                        .a11y_hidden(),
                ),
        );
    }

    section
}

fn build_drill_down_list<S: 'static, E: EditHook<S>, A: ActionHook<S>>(
    panel: &FilesPanel,
    config: &FilesViewConfig,
    hooks: &PanelHooks<S, E, A>,
) -> El {
    let theme = config.theme;
    let mut container = col()
        .key(FILES_TREE_LIST_KEY)
        .w_full()
        .min_w(0.0)
        .px(6.0)
        .py(4.0)
        .gap(2.0);

    // Sticky scope header when drilled into a subfolder.
    if let Some(dir) = panel.focused_dir.as_ref() {
        let ed_up = hooks.edit.clone();
        let act_gallery = hooks.on_action.clone();
        let dir_str = dir.as_str().to_owned();
        let dir_label = dir.file_name().to_owned();
        container = container.child(
            row()
                .key("files-drill-scope-header")
                .w_full()
                .min_w(0.0)
                .h(28.0)
                .px(4.0)
                .mb(4.0)
                .gap(6.0)
                .items_center()
                .radius(6.0)
                .fill(theme.sunken)
                .child(
                    row()
                        .key(FILES_DRILL_UP_KEY)
                        .role("button")
                        .label(tr("files.nav_up"))
                        .focusable(true)
                        .px(6.0)
                        .h(22.0)
                        .items_center()
                        .radius(4.0)
                        .cursor(Cursor::Pointer)
                        .hover_fill(theme.active_tab)
                        .on_press(move |s: &mut S| {
                            let (p, ws) = ed_up(s);
                            p.drill_up(ws);
                        })
                        .child(
                            text(format!("← {}", tr("files.nav_up")))
                                .font(rune::TextStyle::new(11.5, 540.0).lh(14.0))
                                .color(theme.ink)
                                .a11y_hidden(),
                        ),
                )
                .child(
                    text(dir_label)
                        .font(rune::TextStyle::new(12.0, 600.0).lh(16.0))
                        .color(theme.ink)
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(
                    row()
                        .key("files-drill-gallery")
                        .role("button")
                        .label(tr("files.open_folder_gallery"))
                        .help(tr("files.open_folder_gallery"))
                        .focusable(true)
                        .size(22.0, 22.0)
                        .center()
                        .radius(4.0)
                        .cursor(Cursor::Pointer)
                        .hover_fill(theme.active_tab)
                        .on_press_tx(move |s: &mut S, tx| {
                            act_gallery(
                                s,
                                FilesAction::OpenFolderBrowser(Some(dir_str.clone())),
                                tx,
                            );
                        })
                        .child(
                            icon(&glyphs::FOLDER_OPEN, 12.0)
                                .color(theme.muted)
                                .a11y_hidden(),
                        ),
                ),
        );
    }

    if panel.scoped_entries.is_empty() {
        return container.child(
            col()
                .key("files-empty")
                .w_full()
                .min_w(0.0)
                .px(8.0)
                .py(18.0)
                .child(
                    text(tr("files.empty_folder_hint"))
                        .font(theme.detail)
                        .color(theme.muted)
                        .w_full()
                        .min_w(0.0)
                        .wrap_anywhere(),
                ),
        );
    }

    for entry in &panel.scoped_entries {
        container = container.child(build_drill_down_row(panel, entry, config, hooks));
    }
    container
}

fn build_drill_down_row<S: 'static, E: EditHook<S>, A: ActionHook<S>>(
    panel: &FilesPanel,
    entry: &TreeEntry,
    config: &FilesViewConfig,
    hooks: &PanelHooks<S, E, A>,
) -> El {
    let theme = config.theme;
    let path = entry.path.clone();
    let kind = entry.kind;
    let is_dir = kind == EntryKind::Directory;
    let rkey = row_key(&path);
    let dirty = panel.dirty_paths.contains(&path);
    let hidden = panel.site_reason(&path);
    let is_active = panel.active.as_ref() == Some(&path);
    let is_selected = panel.selected.as_ref() == Some(&path);
    let highlighted = is_active || (panel.active.is_none() && is_selected);

    let extracted_title = if kind == EntryKind::Markdown {
        panel
            .cached_note_title(path.as_str())
            .filter(|t| {
                let stem = Path::new(&entry.name)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or(&entry.name);
                !t.eq_ignore_ascii_case(stem)
            })
            .map(str::to_owned)
    } else {
        None
    };

    let bg = if highlighted {
        theme.active_tab
    } else if is_selected {
        theme.hover
    } else {
        Color::TRANSPARENT
    };
    let name_color = if kind == EntryKind::Other || hidden.is_some() {
        theme.muted.alpha(0.85)
    } else if highlighted {
        theme.ink
    } else {
        theme.ink.alpha(0.84)
    };

    let entry_icon = match kind {
        EntryKind::Directory => &glyphs::FOLDER,
        EntryKind::Markdown => &glyphs::FILE_TEXT,
        EntryKind::Pdf | EntryKind::Other => &glyphs::FILE,
    };

    let label_col = if let Some(title) = extracted_title {
        col()
            .grow(1.0)
            .min_w(0.0)
            .gap(1.0)
            .child(
                text(title)
                    .font(theme.tree_row_font(highlighted))
                    .color(name_color)
                    .truncate(),
            )
            .child(
                text(&entry.name)
                    .font(rune::TextStyle::new(10.5, 400.0).lh(13.0))
                    .color(theme.muted.alpha(0.82))
                    .truncate(),
            )
    } else {
        col().grow(1.0).min_w(0.0).child(
            text(&entry.name)
                .font(theme.tree_row_font(highlighted))
                .color(name_color)
                .truncate(),
        )
    };

    let mut row_el = row()
        .key(rkey.clone())
        .role("treeitem")
        .label(entry.name.clone())
        .help(path.to_string())
        .w_full()
        .min_w(0.0)
        .min_h(28.0)
        .px(7.0)
        .py(4.0)
        .gap(6.0)
        .items_center()
        .radius(6.0)
        .cursor(Cursor::Pointer)
        .fill(bg);
    if !highlighted && !is_selected {
        row_el = row_el.hover_fill(theme.hover);
    }

    row_el = row_el
        .child(
            icon(entry_icon, 13.5)
                .color(if highlighted || is_dir {
                    if highlighted {
                        theme.accent
                    } else {
                        theme.muted
                    }
                } else {
                    theme.muted.alpha(0.85)
                })
                .shrink_by(0.0)
                .a11y_hidden(),
        )
        .child(label_col);

    if dirty {
        row_el = row_el.child(
            el().key("dirty-dot")
                .size(6.0, 6.0)
                .radius(3.0)
                .fill(theme.accent)
                .shrink_by(0.0)
                .a11y_hidden(),
        );
    }

    if is_dir {
        row_el = row_el.child(
            text("›")
                .font(rune::TextStyle::new(13.0, 500.0).lh(14.0))
                .color(theme.muted.alpha(0.7))
                .shrink_by(0.0)
                .a11y_hidden(),
        );
    } else if kind == EntryKind::Markdown {
        let rel = path.as_str().to_owned();
        let is_starred = config.pinned_notes.iter().any(|p| p == &rel);
        let act_star = hooks.on_action.clone();
        row_el = row_el.child(
            row()
                .key(format!("files-star-{rkey}"))
                .role("button")
                .label(tr(if is_starred {
                    "files.unstar_note"
                } else {
                    "files.star_note"
                }))
                .size(18.0, 18.0)
                .center()
                .radius(4.0)
                .cursor(Cursor::Pointer)
                .shrink_by(0.0)
                .hover_fill(theme.hover)
                .on_press_tx(move |s: &mut S, tx| {
                    act_star(s, FilesAction::ToggleStar(rel.clone()), tx);
                })
                .child(
                    text(if is_starred { "★" } else { "☆" })
                        .font(rune::TextStyle::new(11.0, 500.0).lh(14.0))
                        .color(if is_starred {
                            theme.accent
                        } else {
                            theme.muted.alpha(0.55)
                        })
                        .a11y_hidden(),
                ),
        );
    }

    let ed_click = hooks.edit.clone();
    let act_click = hooks.on_action.clone();
    let p_click = path.clone();
    let gesture = config.open_gesture;
    let ed_dbl = hooks.edit.clone();
    let act_dbl = hooks.on_action.clone();
    let p_dbl = path.clone();
    let ed_sec = hooks.edit.clone();
    let p_sec = path;

    row_el
        .on_press_tx(move |s: &mut S, tx| {
            tx.focus(FILES_TREE_SCROLL_KEY, false);
            if is_dir {
                let (p, ws) = ed_click(s);
                p.drill_into(Some(p_click.clone()), ws);
            } else {
                let rel = p_click.as_str().to_owned();
                {
                    let (p, _) = ed_click(s);
                    p.select_path(&p_click);
                    p.close_menus();
                }
                match gesture {
                    FileOpenGesture::Preview => {
                        act_click(s, FilesAction::PreviewFile(rel), tx);
                    }
                    FileOpenGesture::SingleClick => {
                        act_click(s, FilesAction::OpenFile(rel), tx);
                    }
                    FileOpenGesture::DoubleClick => {}
                }
            }
        })
        .on_double_press_tx(move |s: &mut S, tx| {
            if !is_dir {
                let rel = p_dbl.as_str().to_owned();
                let (p, _) = ed_dbl(s);
                p.select_path(&p_dbl);
                p.close_menus();
                act_dbl(s, FilesAction::OpenFile(rel), tx);
            }
        })
        .on_secondary_press(move |s: &mut S, point, _tx| {
            ed_sec(s).0.open_row_context_menu(&p_sec, point);
        })
}

fn build_tree_row<S: 'static, E: EditHook<S>, A: ActionHook<S>>(
    panel: &FilesPanel,
    row_data: &FilesTreeRow,
    config: &FilesViewConfig,
    hooks: &PanelHooks<S, E, A>,
) -> El {
    let theme = config.theme;
    let path = row_data.entry.path.clone();
    let kind = row_data.entry.kind;
    let is_dir = kind == EntryKind::Directory;
    let dirty = panel.dirty_paths.contains(&path);
    let hidden = panel.site_reason(&path);
    let is_active = panel.active.as_ref() == Some(&path);
    let is_selected = panel.selected.as_ref() == Some(&path);
    let highlighted = is_active || (panel.active.is_none() && is_selected);
    let drop_target = if is_dir {
        Some(path.clone())
    } else {
        path.parent()
    };
    let drop_state = panel
        .drag_destination
        .as_ref()
        .filter(|(t, _)| *t == drop_target && is_dir)
        .map(|(_, valid)| *valid);

    let bg = match drop_state {
        Some(true) => theme.accent.alpha(0.16),
        Some(false) => theme.error.alpha(0.14),
        None if highlighted => theme.active_tab,
        None if is_selected => theme.hover,
        None => Color::TRANSPARENT,
    };
    let name_color = if kind == EntryKind::Other || hidden.is_some() {
        theme.muted.alpha(0.85)
    } else if highlighted {
        theme.ink
    } else {
        theme.ink.alpha(0.76)
    };
    let tooltip = match hidden {
        Some(reason) => format!("{path}\n{}", reason.tooltip()),
        None => path.to_string(),
    };
    let entry_icon = match (kind, row_data.expanded) {
        (EntryKind::Directory, true) => &glyphs::FOLDER_OPEN,
        (EntryKind::Directory, false) => &glyphs::FOLDER,
        (EntryKind::Markdown, _) => &glyphs::FILE_TEXT,
        (EntryKind::Pdf | EntryKind::Other, _) => &glyphs::FILE,
    };

    let mut row_el = row()
        .role("treeitem")
        .label(row_data.entry.name.clone())
        .help(tooltip)
        .w_full()
        .h(ROW_HEIGHT)
        .pl(6.0 + row_data.depth as f32 * INDENT_STEP)
        .pr(8.0)
        .gap(5.0)
        .items_center()
        .radius(5.0)
        .cursor(Cursor::Pointer)
        .fill(bg);

    if let Some(valid) = drop_state {
        row_el = row_el.border(1.0, if valid { theme.accent } else { theme.error });
    } else if !highlighted && !is_selected {
        row_el = row_el.hover_fill(theme.hover);
    }

    for level in 0..row_data.depth {
        let guide_x = 6.0 + level as f32 * INDENT_STEP + 8.0;
        row_el = row_el.child(
            el().key(format!("guide-{level}"))
                .pin(Some(guide_x), Some(0.0), None, Some(0.0))
                .w(1.0)
                .fill(theme.rule.alpha(0.5))
                .a11y_hidden(),
        );
    }

    let disclosure = if is_dir {
        let ed_disc = hooks.edit.clone();
        let disc_path = path.clone();
        let disc_label = i18n_text(
            if row_data.expanded {
                "folders.collapse_tree"
            } else {
                "folders.expand_tree"
            },
            &[("name".to_owned(), row_data.entry.name.clone())],
            &row_data.entry.name,
        );
        el().key("disclosure")
            .role("button")
            .label(disc_label)
            .size(16.0, 16.0)
            .center()
            .radius(4.0)
            .hover_fill(theme.hover)
            .on_press_tx(move |s: &mut S, tx| {
                let (p, ws) = ed_disc(s);
                p.toggle_directory(&disc_path, ws);
                tx.focus(FILES_TREE_SCROLL_KEY, false);
            })
            .child(
                icon(&glyphs::CHEVRON_DOWN, 11.0)
                    .color(theme.muted)
                    .icon_rotation(if row_data.expanded { 0.0 } else { -FRAC_PI_2 })
                    .motion(Spring::SNAPPY)
                    .a11y_hidden(),
            )
    } else {
        el().size(16.0, 16.0).a11y_hidden()
    };

    row_el = row_el
        .child(disclosure)
        .child(
            icon(entry_icon, 13.0)
                .color(if highlighted {
                    theme.accent
                } else {
                    theme.muted
                })
                .a11y_hidden(),
        )
        .child(
            text(&row_data.entry.name)
                .font(theme.tree_row_font(highlighted))
                .color(name_color)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .truncate(),
        );

    if dirty {
        row_el = row_el.child(
            el().key("dirty-dot")
                .size(6.0, 6.0)
                .radius(3.0)
                .fill(theme.accent)
                .a11y_hidden(),
        );
    }
    if hidden.is_some() {
        row_el = row_el.child(
            icon(&glyphs::EYE_OFF, 12.0)
                .key("site-hidden")
                .color(theme.muted)
                .a11y_hidden(),
        );
    }
    if kind == EntryKind::Markdown {
        let rel = path.as_str().to_owned();
        let is_starred = config.pinned_notes.iter().any(|p| p == &rel);
        let act_star = hooks.on_action.clone();
        row_el = row_el.child(
            row()
                .key(format!("files-star-{}", row_data.row_key))
                .role("button")
                .label(tr(if is_starred {
                    "files.unstar_note"
                } else {
                    "files.star_note"
                }))
                .size(18.0, 18.0)
                .center()
                .radius(4.0)
                .cursor(Cursor::Pointer)
                .hover_fill(theme.hover)
                .on_press_tx(move |s: &mut S, tx| {
                    act_star(s, FilesAction::ToggleStar(rel.clone()), tx);
                })
                .child(
                    text(if is_starred { "★" } else { "☆" })
                        .font(rune::TextStyle::new(11.0, 500.0).lh(14.0))
                        .color(if is_starred {
                            theme.accent
                        } else {
                            theme.muted.alpha(0.55)
                        })
                        .a11y_hidden(),
                ),
        );
    }

    let gesture = config.open_gesture;
    let click_hooks = hooks.clone();
    let p_click = path.clone();
    let dbl_hooks = hooks.clone();
    let p_dbl = path.clone();
    let ed_sec = hooks.edit.clone();
    let p_sec = path.clone();
    let p_drag = path;
    let ed_drag_end = hooks.edit.clone();
    let target_hover = drop_target.clone();
    let ed_hover = hooks.edit.clone();
    let target_drop = drop_target.clone();
    let drop_hooks = hooks.clone();
    let target_ext_hover = drop_target.clone();
    let ed_ext_hover = hooks.edit.clone();
    let ext_drop_hooks = hooks.clone();

    row_el
        .on_press_tx(move |s: &mut S, tx| {
            tx.focus(FILES_TREE_SCROLL_KEY, false);
            click_hooks.run_actions(s, tx, |p, ws| {
                p.click_row(&p_click, 1, gesture, ws).into_iter().collect()
            });
        })
        .on_double_press_tx(move |s: &mut S, tx| {
            tx.focus(FILES_TREE_SCROLL_KEY, false);
            dbl_hooks.run_actions(s, tx, |p, ws| {
                p.click_row(&p_dbl, 2, gesture, ws).into_iter().collect()
            });
        })
        .on_secondary_press(move |s: &mut S, point, _tx| {
            ed_sec(s).0.open_row_context_menu(&p_sec, point);
        })
        .on_drag_payload(move |_s: &S| {
            Some(DragPayload::tagged(
                DRAG_ENTRY_TAG,
                DraggedEntry {
                    path: p_drag.clone(),
                    kind,
                },
            ))
        })
        .drag_preview_label(row_data.entry.name.clone())
        .on_payload_drag_end(move |s: &mut S, _outcome, tx| {
            let p = ed_drag_end(s).0;
            p.drag_destination = None;
            p.hover_expand = None;
            tx.cancel_wake(HOVER_EXPAND_WAKE_KEY);
        })
        .accepts_payload(|_s: &S, payload: &DragPayload| {
            payload.downcast_ref::<DraggedEntry>().is_some()
        })
        .on_payload_hover(move |s: &mut S, hover: &PayloadHover, tx| {
            let p = ed_hover(s).0;
            if hover.left() {
                if p.drag_destination
                    .as_ref()
                    .is_some_and(|(t, _)| *t == target_hover)
                {
                    p.drag_destination = None;
                }
                if let Some(dir) = &target_hover
                    && p.hover_expand.as_ref().is_some_and(|(d, _)| d == dir)
                {
                    p.hover_expand = None;
                    tx.cancel_wake(HOVER_EXPAND_WAKE_KEY);
                }
            } else {
                let valid = hover
                    .downcast_ref::<DraggedEntry>()
                    .is_some_and(|e| move_plan(&e.path, target_hover.as_ref()).is_ok());
                p.drag_destination = Some((target_hover.clone(), valid));
                if valid
                    && is_dir
                    && let Some(dir) = &target_hover
                    && !p.tree.is_expanded(dir)
                    && p.hover_expand.as_ref().is_none_or(|(d, _)| d != dir)
                {
                    let due = tx.clock() + HOVER_EXPAND_DELAY.as_secs_f64();
                    p.hover_expand = Some((dir.clone(), due));
                    tx.wake_at_key(HOVER_EXPAND_WAKE_KEY, due);
                }
            }
        })
        .on_payload_drop(move |s: &mut S, payload: &DragPayload, _pt, tx| {
            if let Some(dragged) = payload.downcast_ref::<DraggedEntry>().cloned() {
                drop_hooks.run_actions(s, tx, |p, ws| {
                    p.move_entry(ws, &dragged.path, target_drop.as_ref())
                });
            }
        })
        .on_drop_hover(move |s: &mut S, over: bool, _tx| {
            let p = ed_ext_hover(s).0;
            if over {
                p.drag_destination = Some((target_ext_hover.clone(), true));
            } else if p
                .drag_destination
                .as_ref()
                .is_some_and(|(t, _)| *t == target_ext_hover)
            {
                p.drag_destination = None;
            }
        })
        .on_drop_files(move |s: &mut S, files: &[PathBuf], tx| {
            ext_drop_hooks.run_actions(s, tx, |p, ws| {
                p.import_external(ws, files, drop_target.as_ref())
            });
        })
}

fn build_context_menu<S: 'static, E: EditHook<S>, A: ActionHook<S>>(
    panel: &FilesPanel,
    config: &FilesViewConfig,
    kit: &Kit,
    overlays: &mut Vec<El>,
    trigger: El,
    hooks: &PanelHooks<S, E, A>,
) -> El {
    let theme = config.theme;
    let frosted_fill = theme.raised.alpha(if theme.dark { 0.90 } else { 0.94 });
    let ctx = panel.context_menu.clone();
    let point = ctx.as_ref().map(|m| m.point);
    let directory = ctx.as_ref().and_then(|m| m.directory.clone());

    let ed_close = hooks.edit.clone();
    let mut menu = context_menu(FILES_CONTEXT_MENU_KEY, trigger, point)
        .label(tr("panels.files"))
        .min_width(220.0)
        .backdrop_blur(14.0)
        .surface_fill(frosted_fill)
        .on_close(move |s: &mut S| ed_close(s).0.context_menu = None);

    menu = append_create_items(menu, directory.clone(), hooks);

    if let Some(ctx) = ctx
        && let Some(entry) = ctx.entry
    {
        let entry_kind = ctx.entry_kind;
        let entry_str = entry.as_str().to_owned();
        if entry_kind != Some(EntryKind::Directory) {
            menu = menu
                .separator()
                .item(hooks.action_item(
                    tr("files.open_entry"),
                    FilesAction::OpenFile(entry_str.clone()),
                ))
                .item(hooks.action_item(
                    tr("files.open_split"),
                    FilesAction::OpenSplit(entry_str.clone()),
                ))
                .item(hooks.action_item(
                    tr("files.open_new_window"),
                    FilesAction::OpenNewWindow(entry_str.clone()),
                ));
            if config.plugins.enabled(plugin_ids::MEDIA_PREVIEW)
                && entry_kind == Some(EntryKind::Other)
                && is_media_playback_extension(&entry)
            {
                menu = menu.item(hooks.action_item(
                    tr("files.play_media"),
                    FilesAction::PlayMedia(entry_str.clone()),
                ));
            }
        }

        if config.plugins.enabled(plugin_ids::SITE_PUBLISHING)
            && let Some(kind @ (EntryKind::Markdown | EntryKind::Directory)) = entry_kind
        {
            let hidden = panel.site_reason(&entry).is_some();
            let site_hooks = hooks.clone();
            let target = entry.clone();
            menu = menu.separator().item(
                MenuItem::new(tr(if hidden {
                    "site_visibility.show"
                } else {
                    "site_visibility.hide"
                }))
                .icon(if hidden {
                    &glyphs::EYE
                } else {
                    &glyphs::EYE_OFF
                })
                .on_select_tx(move |s: &mut S, tx| {
                    site_hooks.run_actions(s, tx, |p, ws| {
                        p.context_menu = None;
                        p.toggle_site_visibility(ws, &target, kind)
                    });
                }),
            );
        }

        if config.plugins.enabled(plugin_ids::DOCUMENT_EXPORT) && entry.is_markdown() {
            menu = menu.separator().item(hooks.action_item(
                tr("menu.export"),
                FilesAction::ExportFile(entry_str.clone()),
            ));
        }

        menu = append_workspace_plugin_items(
            menu,
            &config.plugins,
            directory.as_ref().map(|d| d.as_str().to_owned()),
            hooks,
        );

        if config.plugins.enabled(plugin_ids::FEISHU) && entry.is_markdown() {
            menu = menu.separator();
            for (action_id, label_key) in FEISHU_NOTE_COMMANDS {
                menu = menu.item(hooks.action_item(
                    tr(label_key),
                    FilesAction::FeishuAction(action_id, Some(entry_str.clone())),
                ));
            }
        }

        let ed_rename = hooks.edit.clone();
        let p_rename = entry.clone();
        let ed_move = hooks.edit.clone();
        let p_move = entry.clone();
        let ed_copy = hooks.edit.clone();
        let p_copy = entry_str;
        let reveal_hooks = hooks.clone();
        let p_reveal = entry.clone();
        let ed_del = hooks.edit.clone();

        let rename_label = tr("files.rename")
            .trim_end_matches(" (F2)")
            .trim_end_matches("（F2）")
            .to_owned();
        menu =
            menu.separator()
                .item(MenuItem::new(rename_label).shortcut("F2").on_select_tx(
                    move |s: &mut S, tx| {
                        let p = ed_rename(s).0;
                        p.context_menu = None;
                        p.start_rename(p_rename.clone());
                        tx.focus_when_shown(FILES_DIALOG_INPUT_KEY, false);
                    },
                ))
                .item(MenuItem::new(tr("files.move_to_folder")).on_select_tx(
                    move |s: &mut S, tx| {
                        let (p, ws) = ed_move(s);
                        p.context_menu = None;
                        p.start_move_dialog(p_move.clone(), ws);
                        tx.focus_when_shown(FILES_MOVE_FILTER_KEY, false);
                    },
                ))
                .item(MenuItem::new(tr("files.copy_relative_path")).on_select_tx(
                    move |s: &mut S, tx| {
                        ed_copy(s).0.context_menu = None;
                        tx.copy(p_copy.clone());
                    },
                ))
                .item(
                    MenuItem::new(tr("files.show_in_file_manager")).on_select_tx(
                        move |s: &mut S, tx| {
                            let notice = {
                                let (p, ws) = (reveal_hooks.edit)(s);
                                p.context_menu = None;
                                match ws
                                    .sandboxed_real_path(&p_reveal)
                                    .map_err(|e| {
                                        path_error("files.reveal_failed", "show", &p_reveal, &e)
                                    })
                                    .and_then(|real| {
                                        tx.reveal_path(&real).map_err(|e| {
                                            path_error("files.reveal_failed", "show", &p_reveal, &e)
                                        })
                                    }) {
                                    Ok(()) => None,
                                    Err(msg) => {
                                        p.error = Some(msg.clone());
                                        Some(msg)
                                    }
                                }
                            };
                            if let Some(msg) = notice {
                                (reveal_hooks.on_action)(s, FilesAction::ShowNotice(msg), tx);
                            }
                        },
                    ),
                )
                .separator()
                .item(
                    MenuItem::new(tr("files.move_to_trash"))
                        .danger(true)
                        .on_select_tx(move |s: &mut S, _tx| {
                            let p = ed_del(s).0;
                            p.context_menu = None;
                            p.start_delete(entry.clone());
                        }),
                );
    } else {
        menu = append_workspace_plugin_items(menu, &config.plugins, None, hooks);
    }

    menu.build(kit, overlays).w_full().grow(1.0).min_h(0.0)
}

fn append_create_items<S: 'static, E: EditHook<S>, A: ActionHook<S>>(
    mut menu: Menu,
    directory: Option<WorkspacePath>,
    hooks: &PanelHooks<S, E, A>,
) -> Menu {
    for (kind, key) in [
        (CreateKind::MarkdownFile, "files.new_file"),
        (CreateKind::Directory, "files.new_folder"),
    ] {
        let ed = hooks.edit.clone();
        let dir = directory.clone();
        menu = menu.item(MenuItem::new(tr(key)).on_select_tx(move |s: &mut S, tx| {
            let p = ed(s).0;
            p.close_menus();
            p.start_create(kind, dir.clone());
            tx.focus_when_shown(FILES_DIALOG_INPUT_KEY, false);
        }));
    }
    menu
}

fn append_workspace_plugin_items<S: 'static, E: EditHook<S>, A: ActionHook<S>>(
    mut menu: Menu,
    plugins: &PluginSettings,
    import_dir: Option<String>,
    hooks: &PanelHooks<S, E, A>,
) -> Menu {
    if plugins.enabled(plugin_ids::SITE_PUBLISHING) {
        menu = menu
            .separator()
            .item(hooks.action_item(tr("files.export_site"), FilesAction::ExportSite))
            .item(hooks.action_item(tr("github.publish_docs"), FilesAction::PublishGitHubDocs))
            .item(hooks.action_item(tr("site_publish.title"), FilesAction::PublishSite));
    }
    if plugins.enabled(plugin_ids::FEISHU) {
        menu = menu.separator().item(hooks.action_item(
            tr("feishu_sync.import_title"),
            FilesAction::FeishuAction(actions::FEISHU_IMPORT_ID, import_dir),
        ));
    }
    menu
}

fn build_active_dialog<S: 'static, E: EditHook<S>, A: ActionHook<S>>(
    panel: &FilesPanel,
    config: &FilesViewConfig,
    kit: &Kit,
    overlays: &mut Vec<El>,
    hooks: &PanelHooks<S, E, A>,
) {
    let Some(dialog) = panel.dialog.as_ref() else {
        return;
    };
    let theme = config.theme;
    match dialog {
        FilesDialog::Create(state) => {
            let noun = state.kind.noun();
            let title = i18n_text(
                "files.new_kind",
                &[("kind".to_owned(), noun.clone())],
                &format!("New {noun}"),
            );
            let target = state.directory.as_ref().map_or_else(
                || tr("files.workspace_root"),
                |path| {
                    format!(
                        "{} / {}",
                        tr("files.workspace_root"),
                        path.as_str().replace('/', " / ")
                    )
                },
            );
            let key_hooks = hooks.clone();
            let mut body = col()
                .w_full()
                .gap(8.0)
                .on_key_preview(move |s: &mut S, ev: &KeyEvent, tx| match &ev.key {
                    Key::Enter => {
                        key_hooks.run_actions(s, tx, FilesPanel::confirm_create);
                        true
                    }
                    Key::Escape => {
                        (key_hooks.edit)(s).0.close_dialog();
                        true
                    }
                    _ => false,
                })
                .child(
                    text(tr("files.name_label"))
                        .font(theme.detail)
                        .color(theme.muted),
                )
                .child(hooks.dialog_input(
                    panel,
                    theme,
                    FILES_DIALOG_INPUT_KEY,
                    InputMode::Text,
                    tr("files.name_placeholder"),
                    FilesPanel::validate_active_dialog,
                ));
            if let Some(err) = state.error.as_deref() {
                body = body.child(
                    text(err)
                        .font(theme.detail)
                        .color(theme.error)
                        .w_full()
                        .min_w(0.0)
                        .wrap_anywhere(),
                );
            }

            Dialog::new(
                "files-create-dialog",
                crate::text_bounds::soft_break_unbreakable(&title),
            )
            .open(true)
            .fit()
            .width(440.0)
            .description(crate::text_bounds::soft_break_unbreakable(&target))
            .body_padded(true)
            .close_label(tr("files.cancel"))
            .child(body)
            .footer(hooks.dialog_footer(
                kit,
                tr("files.create"),
                ButtonVariant::Submit,
                state.error.is_some(),
                FilesPanel::confirm_create,
            ))
            .on_close::<S>(hooks.close_dialog_cb())
            .build(kit, overlays);
        }

        FilesDialog::Rename(state) => {
            let name = state.from.file_name().to_owned();
            let title = i18n_text(
                "files.rename_named",
                &[("name".to_owned(), name.clone())],
                &format!("Rename {name}"),
            );
            let key_hooks = hooks.clone();
            let mut body = col()
                .w_full()
                .gap(8.0)
                .on_key_preview(move |s: &mut S, ev: &KeyEvent, tx| match &ev.key {
                    Key::Enter => {
                        key_hooks.run_actions(s, tx, FilesPanel::confirm_rename);
                        true
                    }
                    Key::Escape => {
                        (key_hooks.edit)(s).0.close_dialog();
                        true
                    }
                    _ => false,
                })
                .child(
                    text(tr("files.name_label"))
                        .font(theme.detail)
                        .color(theme.muted),
                )
                .child(hooks.dialog_input(
                    panel,
                    theme,
                    FILES_DIALOG_INPUT_KEY,
                    InputMode::Text,
                    tr("files.name_placeholder"),
                    FilesPanel::validate_active_dialog,
                ));
            if let Some(warn) = panel.rename_warning() {
                let approved = state.extension_approved.is_some();
                body = body.child(
                    row()
                        .key("files-rename-warning")
                        .w_full()
                        .min_w(0.0)
                        .px(8.0)
                        .py(6.0)
                        .gap(6.0)
                        .radius(6.0)
                        .fill(theme.warning.alpha(if approved { 0.22 } else { 0.12 }))
                        .border(1.0, theme.warning.alpha(0.45))
                        .clip_rounded(6.0)
                        .child(
                            icon(&glyphs::WARNING, 14.0)
                                .color(theme.warning)
                                .a11y_hidden(),
                        )
                        .child(
                            text(warn)
                                .font(theme.detail)
                                .color(theme.warning)
                                .grow(1.0)
                                .shrink()
                                .min_w(0.0)
                                .wrap_anywhere(),
                        ),
                );
            }
            if let Some(err) = state.error.as_deref() {
                body = body.child(
                    text(err)
                        .font(theme.detail)
                        .color(theme.error)
                        .w_full()
                        .min_w(0.0)
                        .wrap_anywhere(),
                );
            }

            Dialog::new(
                "files-rename-dialog",
                crate::text_bounds::soft_break_unbreakable(&title),
            )
            .open(true)
            .fit()
            .width(440.0)
            .description(crate::text_bounds::soft_break_unbreakable(
                &state.from.to_string(),
            ))
            .body_padded(true)
            .close_label(tr("files.cancel"))
            .child(body)
            .footer(hooks.dialog_footer(
                kit,
                tr("files.confirm"),
                if state.extension_approved.is_some() {
                    ButtonVariant::Warning
                } else {
                    ButtonVariant::Submit
                },
                state.error.is_some(),
                FilesPanel::confirm_rename,
            ))
            .on_close::<S>(hooks.close_dialog_cb())
            .build(kit, overlays);
        }

        FilesDialog::IncompleteRename(state) => {
            let summary = skipped_summary(&state.skipped);
            let message = i18n_text(
                "files.rename_incomplete_message",
                &[("files".to_owned(), summary.clone())],
                &format!("Links in these files cannot be updated:\n{summary}"),
            );
            Dialog::new(
                "files-incomplete-rename-dialog",
                tr("files.rename_incomplete_title"),
            )
            .open(true)
            .fit()
            .width(460.0)
            .body_padded(true)
            .close_label(tr("files.cancel"))
            .child(
                text(message)
                    .font(theme.detail)
                    .color(theme.ink)
                    .wrap_anywhere(),
            )
            .footer(hooks.dialog_footer(
                kit,
                tr("files.rename_incomplete_confirm"),
                ButtonVariant::Warning,
                false,
                FilesPanel::confirm_incomplete_rename,
            ))
            .on_close::<S>(hooks.close_dialog_cb())
            .build(kit, overlays);
        }

        FilesDialog::MoveToFolder(state) => {
            let mut list = col()
                .key("files-move-folder-list")
                .w_full()
                .max_h(260.0)
                .gap(2.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                });

            for (pos, &opt_idx) in state.filtered.iter().enumerate() {
                let Some(opt) = state.options.get(opt_idx) else {
                    continue;
                };
                let is_sel = pos == state.selected;
                let disabled = opt.refusal.is_some();
                let mut item = row()
                    .key(format!("move-opt-{opt_idx}"))
                    .role("option")
                    .w_full()
                    .px(8.0)
                    .py(6.0)
                    .gap(6.0)
                    .items_center()
                    .justify_between()
                    .radius(5.0)
                    .fill(if is_sel {
                        theme.active_tab
                    } else {
                        Color::TRANSPARENT
                    });
                if !disabled {
                    let ed_pick = hooks.edit.clone();
                    let dbl_hooks = hooks.clone();
                    item = item
                        .cursor(Cursor::Pointer)
                        .hover_fill(theme.hover)
                        .on_press(move |s: &mut S| {
                            if let Some(FilesDialog::MoveToFolder(m)) = ed_pick(s).0.dialog.as_mut()
                            {
                                m.selected = pos;
                                m.error = None;
                            }
                        })
                        .on_double_press_tx(move |s: &mut S, tx| {
                            dbl_hooks.run_actions(s, tx, |p, ws| {
                                if let Some(FilesDialog::MoveToFolder(m)) = p.dialog.as_mut() {
                                    m.selected = pos;
                                }
                                p.confirm_move_dialog(ws)
                            });
                        });
                }
                item = item.child(
                    row()
                        .gap(6.0)
                        .items_center()
                        .min_w(0.0)
                        .grow(1.0)
                        .child(icon(&glyphs::FOLDER, 13.0).color(theme.muted).a11y_hidden())
                        .child(
                            text(&opt.label)
                                .font(theme.detail)
                                .color(if disabled { theme.muted } else { theme.ink })
                                .truncate(),
                        ),
                );
                if let Some(refusal) = opt.refusal {
                    item = item.child(
                        text(move_refusal_message(refusal))
                            .font(theme.detail)
                            .color(theme.muted)
                            .truncate(),
                    );
                }
                list = list.child(item);
            }

            let key_hooks = hooks.clone();
            let mut body = col()
                .w_full()
                .gap(8.0)
                .on_key_preview(move |s: &mut S, ev: &KeyEvent, tx| match &ev.key {
                    Key::Up => {
                        (key_hooks.edit)(s).0.step_move_selection(-1);
                        true
                    }
                    Key::Down => {
                        (key_hooks.edit)(s).0.step_move_selection(1);
                        true
                    }
                    Key::Enter => {
                        key_hooks.run_actions(s, tx, FilesPanel::confirm_move_dialog);
                        true
                    }
                    Key::Escape => {
                        (key_hooks.edit)(s).0.close_dialog();
                        true
                    }
                    _ => false,
                })
                .child(hooks.dialog_input(
                    panel,
                    theme,
                    FILES_MOVE_FILTER_KEY,
                    InputMode::Search,
                    tr("files.choose_move_folder"),
                    |p, _| p.update_move_filter(),
                ))
                .child(list);

            if let Some(err) = state.error.as_deref() {
                body = body.child(
                    text(err)
                        .font(theme.detail)
                        .color(theme.error)
                        .w_full()
                        .min_w(0.0)
                        .wrap_anywhere(),
                );
            }

            let can_confirm = state
                .filtered
                .get(state.selected)
                .and_then(|&idx| state.options.get(idx))
                .is_some_and(|opt| opt.refusal.is_none());

            Dialog::new("files-move-dialog", tr("files.move_to_folder"))
                .open(true)
                .fit()
                .width(460.0)
                .description(crate::text_bounds::soft_break_unbreakable(
                    &state.from.to_string(),
                ))
                .body_padded(true)
                .close_label(tr("files.cancel"))
                .child(body)
                .footer(hooks.dialog_footer(
                    kit,
                    tr("files.confirm"),
                    ButtonVariant::Submit,
                    !can_confirm,
                    FilesPanel::confirm_move_dialog,
                ))
                .on_close::<S>(hooks.close_dialog_cb())
                .build(kit, overlays);
        }

        FilesDialog::Delete(state) => {
            let name = state.path.file_name().to_owned();
            let title = i18n_text(
                "files.delete_named",
                &[("name".to_owned(), name.clone())],
                &format!("Move {name} to Trash?"),
            );
            let message = i18n_text(
                "files.delete_confirm",
                &[("path".to_owned(), state.path.to_string())],
                &format!("Move {} to the system trash?", state.path),
            );
            Dialog::new(
                "files-delete-dialog",
                crate::text_bounds::soft_break_unbreakable(&title),
            )
            .open(true)
            .fit()
            .width(440.0)
            .body_padded(true)
            .close_label(tr("files.cancel"))
            .child(
                text(message)
                    .font(theme.detail)
                    .color(theme.ink)
                    .w_full()
                    .min_w(0.0)
                    .wrap_anywhere(),
            )
            .footer(hooks.dialog_footer(
                kit,
                tr("files.delete"),
                ButtonVariant::Danger,
                false,
                FilesPanel::confirm_delete,
            ))
            .on_close::<S>(hooks.close_dialog_cb())
            .build(kit, overlays);
        }
    }
}

// ── Unit & headless Runtime tests ────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use pica_workspace::{SITE_CONFIG_FILE, WorkspaceConfig};
    use rune::{Cx, Env, PathAction, Runtime};

    fn seeded_workspace() -> (tempfile::TempDir, WorkspaceSession) {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path().join("notes/deep")).expect("dirs");
        std::fs::create_dir_all(dir.path().join("笔记 🙂")).expect("cjk dir");
        std::fs::write(dir.path().join("a.md"), "# A\nSee [b](notes/b.md)\n").expect("a.md");
        std::fs::write(dir.path().join("notes/b.md"), "# B\n").expect("b.md");
        std::fs::write(dir.path().join("notes/deep/c.md"), "# C\n").expect("c.md");
        std::fs::write(dir.path().join("笔记 🙂/周报.md"), "# 周报\n").expect("cjk file");
        let session =
            WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).expect("workspace");
        (dir, session)
    }

    fn row_names(tree: &FilesTree) -> Vec<(String, usize)> {
        tree.rows()
            .iter()
            .map(|r| (r.entry.name.clone(), r.depth))
            .collect()
    }

    fn key_ev(key: Key) -> KeyEvent {
        KeyEvent {
            key,
            mods: Mods::default(),
        }
    }

    #[test]
    fn lazy_tree_expand_collapse_follow_watcher_and_gitignore_toggle() {
        let (dir, session) = seeded_workspace();
        std::fs::write(dir.path().join(".gitignore"), "build/\n*.log\n").expect("gitignore");
        std::fs::create_dir_all(dir.path().join("build/nested")).expect("ignored dir");
        std::fs::write(dir.path().join("build/隐藏 🙂.md"), "# hidden").expect("ignored note");
        std::fs::write(dir.path().join("debug.log"), "log").expect("ignored log");

        let mut panel = FilesPanel::new(&session, true);
        let initial = row_names(panel.tree());
        assert!(initial.contains(&("notes".into(), 0)));
        assert!(initial.contains(&("笔记 🙂".into(), 0)));
        assert!(initial.contains(&("a.md".into(), 0)));
        assert!(
            !initial
                .iter()
                .any(|(n, _)| n == "build" || n == "debug.log")
        );
        assert!(!initial.iter().any(|(n, _)| n == "b.md"));

        // Toggle gitignore visibility on -> build/ and debug.log appear lazily.
        assert_eq!(
            panel.toggle_gitignore_visibility(&session),
            Some(FilesAction::GitIgnoreVisibilityChanged(true))
        );
        assert!(panel.show_gitignored());
        assert!(row_names(panel.tree()).contains(&("build".into(), 0)));
        assert!(row_names(panel.tree()).contains(&("debug.log".into(), 0)));
        assert!(
            !row_names(panel.tree())
                .iter()
                .any(|(n, _)| n == "隐藏 🙂.md")
        );

        let build = session.resolve("build").expect("build");
        panel.toggle_directory(&build, &session);
        assert!(panel.is_expanded(&build));
        assert!(row_names(panel.tree()).contains(&("隐藏 🙂.md".into(), 1)));

        // Follow active deep file expands only its ancestors while keeping `build` open.
        let deep_c = session.resolve("notes/deep/c.md").expect("c.md");
        let idx = panel
            .follow_active(Some(&deep_c), &session)
            .expect("revealed row");
        assert_eq!(panel.rows()[idx].entry.name, "c.md");
        assert!(panel.is_expanded(&build));
        assert!(panel.is_expanded(&session.resolve("notes").expect("notes")));
        assert!(panel.is_expanded(&session.resolve("notes/deep").expect("deep")));

        // Incremental watcher update picks up a newly created sibling file.
        std::fs::write(dir.path().join("notes/fresh.md"), "# Fresh").expect("fresh");
        let fresh = session.resolve("notes/fresh.md").expect("fresh path");
        panel.refresh_changes(
            &FileChanges::Paths(std::collections::BTreeSet::from([fresh])),
            &session,
        );
        assert!(row_names(panel.tree()).contains(&("fresh.md".into(), 1)));

        // Toggle gitignore visibility back off.
        assert_eq!(
            panel.toggle_gitignore_visibility(&session),
            Some(FilesAction::GitIgnoreVisibilityChanged(false))
        );
        assert!(!row_names(panel.tree()).iter().any(|(n, _)| n == "build"));

        // Collapse all clears nested expansion state.
        panel.collapse_all(&session);
        assert!(!panel.is_expanded(&session.resolve("notes").expect("notes")));
        assert!(!panel.is_expanded(&session.resolve("notes/deep").expect("deep")));
    }

    #[test]
    fn keyboard_navigation_covers_arrows_home_end_enter_f2_delete_mod_backspace_escape() {
        let (_dir, session) = seeded_workspace();
        let mut panel = FilesPanel::new(&session, false);
        let gesture = FileOpenGesture::Preview;

        let (consumed, _, scroll) = panel.handle_key(&key_ev(Key::Down), gesture, &session);
        assert!(consumed);
        assert!(scroll.is_some());
        let first_path = panel.selected_path().expect("selected").clone();
        assert_eq!(first_path, panel.rows()[0].entry.path);

        // End jumps to last row (`a.md`), emitting PreviewFile in Preview gesture.
        let (consumed, actions, _) = panel.handle_key(&key_ev(Key::End), gesture, &session);
        assert!(consumed);
        assert_eq!(
            panel.selected_path().map(WorkspacePath::as_str),
            Some("a.md")
        );
        assert_eq!(actions, vec![FilesAction::PreviewFile("a.md".into())]);

        // Home jumps back to row 0.
        let (consumed, _, _) = panel.handle_key(&key_ev(Key::Home), gesture, &session);
        assert!(consumed);
        assert_eq!(panel.selected_path(), Some(&first_path));

        // Right expands folder -> Right enters first child -> Left returns -> Left collapses.
        assert!(panel.handle_key(&key_ev(Key::Right), gesture, &session).0);
        assert!(panel.is_expanded(&first_path));
        assert!(panel.handle_key(&key_ev(Key::Right), gesture, &session).0);
        assert_ne!(panel.selected_path(), Some(&first_path));
        assert!(panel.handle_key(&key_ev(Key::Left), gesture, &session).0);
        assert_eq!(panel.selected_path(), Some(&first_path));
        assert!(panel.handle_key(&key_ev(Key::Left), gesture, &session).0);
        assert!(!panel.is_expanded(&first_path));

        // Enter on `a.md` emits OpenFile.
        panel.handle_key(&key_ev(Key::End), gesture, &session);
        let (consumed, actions, _) = panel.handle_key(&key_ev(Key::Enter), gesture, &session);
        assert!(consumed);
        assert_eq!(actions, vec![FilesAction::OpenFile("a.md".into())]);

        // F2 opens Rename dialog with Markdown stem selected.
        assert!(
            panel
                .handle_key(&key_ev(Key::Function(2)), gesture, &session)
                .0
        );
        assert!(matches!(panel.dialog(), Some(FilesDialog::Rename(_))));
        assert_eq!(panel.dialog_input_text(), "a.md");
        assert_eq!(panel.dialog_input.anchor, 0);
        assert_eq!(panel.dialog_input.focus, 1);
        panel.close_dialog();

        // Delete and Mod+Backspace both open Move-to-Trash dialog.
        assert!(panel.handle_key(&key_ev(Key::Delete), gesture, &session).0);
        assert!(matches!(panel.dialog(), Some(FilesDialog::Delete(_))));
        panel.close_dialog();

        let mod_bs = KeyEvent {
            key: Key::Backspace,
            mods: Mods {
                cmd: true,
                ..Mods::default()
            },
        };
        assert!(panel.handle_key(&mod_bs, gesture, &session).0);
        assert!(matches!(panel.dialog(), Some(FilesDialog::Delete(_))));
        panel.close_dialog();

        // Escape clears panel error banner.
        panel.error = Some("transient".into());
        assert!(panel.handle_key(&key_ev(Key::Escape), gesture, &session).0);
        assert!(panel.error().is_none());
    }

    #[test]
    fn create_file_validates_cjk_emoji_and_auto_appends_md() {
        let (dir, mut session) = seeded_workspace();
        let mut panel = FilesPanel::new(&session, false);

        panel.start_create(CreateKind::MarkdownFile, None);
        panel.dialog_input = TextEdit::new(" .md ");
        assert!(panel.confirm_create(&mut session).is_empty());
        assert!(matches!(
            panel.dialog(),
            Some(FilesDialog::Create(CreateDialogState {
                error: Some(_),
                ..
            }))
        ));

        panel.dialog_input = TextEdit::new("bad/name");
        assert!(panel.confirm_create(&mut session).is_empty());
        assert!(matches!(
            panel.dialog(),
            Some(FilesDialog::Create(CreateDialogState {
                error: Some(_),
                ..
            }))
        ));

        panel.dialog_input = TextEdit::new("  新笔记 🙂  ");
        let actions = panel.confirm_create(&mut session);
        assert!(panel.dialog().is_none());
        assert!(dir.path().join("新笔记 🙂.md").is_file());
        assert_eq!(
            actions,
            vec![
                FilesAction::FilesMutated,
                FilesAction::OpenFile("新笔记 🙂.md".into())
            ]
        );
    }

    #[test]
    fn rename_two_step_extension_warning_rewrites_links_and_handles_incomplete_scan() {
        let (dir, mut session) = seeded_workspace();
        let mut panel = FilesPanel::new(&session, false);
        let b = session.resolve("notes/b.md").expect("b.md");

        // Extension-case-only change does NOT warn.
        assert!(markdown_extension_warning(&b, "b.MD").is_none());
        assert!(markdown_extension_warning(&b, "b.txt").is_some());
        assert!(markdown_extension_warning(&b, "plain").is_some());

        // CJK + emoji stem selection selects only stem before `.md`.
        let cjk = session.resolve("笔记 🙂/周报.md").expect("cjk");
        assert_eq!(rename_selection(&cjk), 0.."周报".len());

        // Two-step confirmation for extension change.
        panel.start_rename(b);
        panel.dialog_input = TextEdit::new("renamed 🙂.txt");
        assert!(panel.rename_warning().is_some());

        assert!(panel.confirm_rename(&mut session).is_empty());
        assert!(dir.path().join("notes/b.md").is_file());
        assert!(matches!(
            panel.dialog(),
            Some(FilesDialog::Rename(RenameDialogState {
                extension_approved: Some(approved),
                ..
            })) if approved == "renamed 🙂.txt"
        ));

        let second = panel.confirm_rename(&mut session);
        assert!(panel.dialog().is_none());
        assert!(!dir.path().join("notes/b.md").exists());
        assert!(dir.path().join("notes/renamed 🙂.txt").is_file());
        let a_text = std::fs::read_to_string(dir.path().join("a.md")).expect("a.md");
        assert!(a_text.contains("renamed%20🙂.txt"), "{a_text}");
        assert!(
            second
                .iter()
                .any(|a| matches!(a, FilesAction::Renamed { .. }))
        );

        // Corrupt UTF-8 Markdown file triggers Incomplete Scan Confirmation Dialog.
        std::fs::write(dir.path().join("corrupt.md"), [0xFF, 0xFE, 0xFD]).expect("bad utf8");
        let renamed = session.resolve("notes/renamed 🙂.txt").expect("renamed");
        panel.start_rename(renamed);
        panel.dialog_input = TextEdit::new("final.md");
        assert!(panel.confirm_rename(&mut session).is_empty());
        assert!(dir.path().join("notes/renamed 🙂.txt").is_file());
        assert!(matches!(
            panel.dialog(),
            Some(FilesDialog::IncompleteRename(IncompleteRenameState { skipped, .. }))
                if skipped.iter().any(|p| p.ends_with("corrupt.md"))
        ));

        let confirmed = panel.confirm_incomplete_rename(&mut session);
        assert!(panel.dialog().is_none());
        assert!(dir.path().join("notes/final.md").is_file());
        assert!(
            confirmed
                .iter()
                .any(|a| matches!(a, FilesAction::Renamed { .. }))
        );
    }

    #[test]
    fn dnd_move_plan_rejects_cycles_self_and_same_parent_and_allows_sibling_prefix() {
        let (dir, mut session) = seeded_workspace();
        std::fs::create_dir_all(dir.path().join("notes-old")).expect("sibling prefix");
        let notes = session.resolve("notes").expect("notes");
        let deep = session.resolve("notes/deep").expect("deep");
        let b = session.resolve("notes/b.md").expect("b");
        let top = session.resolve("a.md").expect("a");
        let sibling = session.resolve("notes-old").expect("notes-old");

        assert_eq!(move_plan(&notes, Some(&notes)), Err(MoveRefusal::Itself));
        assert_eq!(move_plan(&notes, Some(&deep)), Err(MoveRefusal::Descendant));
        assert_eq!(move_plan(&b, Some(&notes)), Err(MoveRefusal::SameParent));
        assert_eq!(move_plan(&top, None), Err(MoveRefusal::SameParent));
        assert_eq!(move_plan(&b, None).as_deref(), Ok("b.md"));
        assert_eq!(
            move_plan(&notes, Some(&sibling)).as_deref(),
            Ok("notes-old/notes")
        );

        let mut panel = FilesPanel::new(&session, false);
        panel.start_move_dialog(b, &session);
        panel.dialog_input = TextEdit::new("notes-old");
        panel.update_move_filter();
        let actions = panel.confirm_move_dialog(&mut session);
        assert!(dir.path().join("notes-old/b.md").is_file());
        let a_text = std::fs::read_to_string(dir.path().join("a.md")).expect("a.md");
        assert!(a_text.contains("notes-old/b.md"), "{a_text}");
        assert!(actions.contains(&FilesAction::FilesMutated));
    }

    #[test]
    fn external_file_drop_imports_without_overwriting_and_site_config_error_shows_banner() {
        let (dir, session) = seeded_workspace();
        std::fs::write(dir.path().join(SITE_CONFIG_FILE), "hidden = [").expect("corrupt toml");
        let mut panel = FilesPanel::new(&session, true);
        assert!(panel.site_config_error().is_some());

        std::fs::write(dir.path().join(SITE_CONFIG_FILE), "hidden = []\n").expect("valid toml");
        panel.refresh(&session);
        assert!(panel.site_config_error().is_none());
        let cjk = session.resolve("笔记 🙂/周报.md").expect("cjk");
        panel.follow_active(Some(&cjk), &session);
        let actions = panel.toggle_site_visibility(&session, &cjk, EntryKind::Markdown);
        assert!(actions.contains(&FilesAction::ToggleSiteVisibility("笔记 🙂/周报.md".into())));
        assert_eq!(panel.site_reason(&cjk), Some(&SiteReason::Listed));

        let outside = tempfile::tempdir().expect("outside");
        let dropped = outside.path().join("a.md");
        std::fs::write(&dropped, "# Dropped copy").expect("dropped");
        let import_actions = panel.import_external(&session, &[dropped], None);
        assert!(import_actions.contains(&FilesAction::FilesMutated));
        assert!(dir.path().join("a 2.md").is_file());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a 2.md")).expect("read"),
            "# Dropped copy"
        );
    }

    #[test]
    fn delete_refuses_open_document_and_reports_notice() {
        let (dir, mut session) = seeded_workspace();
        let a = session.resolve("a.md").expect("a.md");
        session.open_document(&a).expect("open");

        let mut panel = FilesPanel::new(&session, false);
        panel.start_delete(a);
        let actions = panel.confirm_delete(&mut session);
        assert!(dir.path().join("a.md").is_file());
        assert!(panel.error().is_some());
        assert!(
            actions
                .iter()
                .any(|act| matches!(act, FilesAction::ShowNotice(_)))
        );
    }

    struct Harness {
        session: WorkspaceSession,
        panel: FilesPanel,
        plugins: PluginSettings,
        actions: Vec<FilesAction>,
    }

    fn harness_view(state: &Harness, _cx: &mut Cx<Harness>) -> El {
        let mut overlays = Vec::new();
        let base = el().w_full().h_full().child(view(
            &state.panel,
            FilesViewConfig {
                theme: WorkbenchTheme::new(true),
                plugins: state.plugins.clone(),
                open_gesture: FileOpenGesture::Preview,
                pinned_notes: Vec::new(),
                recent_notes: Vec::new(),
            },
            &mut overlays,
            |s: &Harness| Some(&s.panel),
            |s: &mut Harness| (&mut s.panel, &mut s.session),
            |s: &mut Harness, action, _tx| s.actions.push(action),
        ));
        rune_kit::root(base, overlays)
    }

    #[test]
    fn headless_runtime_renders_virtual_tree_context_menu_drop_files_and_reveal_path() {
        let (dir, session) = seeded_workspace();
        let plugins = pica_workbench::plugins::all_plugins_enabled();
        let panel = FilesPanel::new(&session, true);
        let a_path = session.resolve("a.md").expect("a.md");
        let a_row_key = row_key(&a_path);

        let mut rt = Runtime::new(
            Harness {
                session,
                panel,
                plugins,
                actions: Vec::new(),
            },
            harness_view,
            (320.0, 520.0),
            Env::new(true, 1.0),
        );
        rt.frame(0.0);

        // Workspace Root toolbar button emits OpenFolderBrowser(None).
        let (rx, ry) = rt
            .find(FILES_WORKSPACE_ROOT_KEY)
            .expect("workspace root btn");
        rt.pointer_down(rx, ry);
        rt.pointer_up(rx, ry);
        rt.frame(0.0);
        assert!(
            rt.state
                .actions
                .contains(&FilesAction::OpenFolderBrowser(None))
        );

        // Right-click `a.md` virtual row opens context menu with plugin-gated items.
        let (ax, ay) = rt.find(&a_row_key).expect("a.md virtual row");
        rt.secondary_down(ax, ay);
        rt.secondary_up(ax, ay);
        rt.frame(0.0);
        assert_eq!(
            rt.state
                .panel
                .context_menu()
                .and_then(|menu| menu.entry.as_ref()),
            Some(&a_path)
        );

        // Dismiss context menu and settle exit transitions so external OS file drop reaches the tree viewport.
        rt.state.panel.close_menus();
        rt.invalidate();
        rt.frame(1.0 / 60.0);
        rt.settle_all();
        rt.frame(1.0 / 60.0);
        let outside = tempfile::tempdir().expect("outside");
        let ext = outside.path().join("dropped 🙂.md");
        std::fs::write(&ext, "# Hello").expect("ext");
        let (sx, sy) = rt.find(FILES_TREE_SCROLL_KEY).expect("scroll viewport");
        rt.drop_files(vec![ext], Some((sx, sy)));
        rt.frame(0.0);
        assert!(dir.path().join("dropped 🙂.md").is_file());

        // Reveal path request captured cleanly by headless Rune runtime.
        let real_a = rt.state.session.sandboxed_real_path(&a_path).expect("real");
        rt.update(|_, tx| {
            tx.reveal_path(&real_a).expect("reveal");
        });
        rt.frame(0.0);
        let reqs = rt.take_path_requests();
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].action, PathAction::Reveal);
        assert_eq!(reqs[0].path, real_a);
    }
}
