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

mod panel_ops;
#[cfg(test)]
mod tests;
mod view;

pub(crate) use self::view::*;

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
    note_titles_rx: Option<std::sync::mpsc::Receiver<NoteTitleBatch>>,
    /// Optional Rune waker waking `poll_all` when background note titles finish loading.
    waker: Option<rune::Waker>,
    /// Whether the top ★ Starred & Recent section is collapsed.
    quick_access_collapsed: bool,
}

type NoteTitleBatch = Vec<(String, Option<String>)>;
