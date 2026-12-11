//! Rune-native Folder Browser for exploring workspace folders in Gallery and
//! List layouts without opening an editor per preview.
//!
//! Directory filtering delegates to [`pica_workspace::FileLister`] and
//! [`pica_workspace::FolderViewRules`] (`.picaignore`, `@include .gitignore`,
//! `@disable`, and default rule-file hiding) identically across both views.
//! Markdown excerpts reuse Pica's single CST (`pica_markdown::SyntaxTree` +
//! `pica_editor::present_block`) over an 8 KiB bounded prefix, loaded
//! asynchronously in batches of 4 via [`rune::task::spawn`] + [`rune::Waker`]
//! into a 96-entry LRU cache that is cleared whenever the browser is hidden.

use std::borrow::Cow;
use std::collections::{HashMap, VecDeque};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::SystemTime;

use chrono::{DateTime, Local};
use pica_buffer::{Rope, TextSource as _};
use pica_editor::{
    Container, Leaf, LeafKind, ListMarker, ProjectionPolicy, RunStyle, ViewportProjection,
    present_block,
};
use pica_markdown::{DialectFlags, SyntaxKind, SyntaxTree};
use pica_media::is_raster_extension;
use pica_settings::FileOpenGesture;
use pica_workspace::{
    EntryKind, FileChanges, FileLister, FolderViewRules, TreeEntry, WorkspacePath,
    WorkspaceSession, is_importable_media_path,
};
use rune::{
    Color, Cursor, El, GrowthSpec, Key, KeyEvent, Live, ScrollSpec, Shadow, Spring, TextStyle, Tx,
    Waker, col, el, icon, oklch, row, text,
};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, glyphs};

use crate::i18n::{self, tr};
use crate::theme::WorkbenchTheme;

/// Root element key of the Folder Browser surface.
pub(crate) const FOLDER_BROWSER_KEY: &str = "folder-browser";
/// Scroll viewport key for Gallery mode.
pub(crate) const FOLDER_GALLERY_SCROLL_KEY: &str = "folder-browser-gallery-scroll";
/// Scroll viewport key for List mode.
pub(crate) const FOLDER_LIST_SCROLL_KEY: &str = "folder-browser-list-scroll";
/// Virtual grid container key in Gallery mode.
pub(crate) const FOLDER_GRID_KEY: &str = "folder-browser-grid";
/// Virtual rows container key in List mode.
pub(crate) const FOLDER_LIST_KEY: &str = "folder-browser-list";
/// Toolbar control keys.
pub(crate) const FOLDER_MODE_SWITCH_KEY: &str = "folder-mode-switch";
pub(crate) const FOLDER_SORT_KEY: &str = "folder-sort-toggle";
pub(crate) const FOLDER_NEW_NOTE_KEY: &str = "folder-new-note";
pub(crate) const FOLDER_UP_KEY: &str = "folder-up";
pub(crate) const FOLDER_GITIGNORED_KEY: &str = "folder-toggle-gitignored";

/// Bounded LRU capacity for decoded Markdown & directory excerpts.
pub(crate) const PREVIEW_CAPACITY: usize = 96;
/// Maximum number of entries decoded per background preview batch.
pub(crate) const PREVIEW_BATCH_SIZE: usize = 4;

const PREVIEW_MAX_BLOCKS: usize = 4;
const PREVIEW_LINE_CHARS: usize = 160;
const GALLERY_CARD_WIDTH: f32 = 248.0;
const GALLERY_CARD_HEIGHT: f32 = 152.0;
const LIST_ROW_HEIGHT: f32 = 32.0;
const DEFAULT_GALLERY_COLUMNS: usize = 3;

/// Stable Rune element key for a folder entry path (never contains `/`).
#[must_use]
pub(crate) fn entry_key(path: &str) -> String {
    let mut key = String::with_capacity("folder-entry-".len() + path.len());
    key.push_str("folder-entry-");
    for ch in path.chars() {
        match ch {
            '%' => key.push_str("%25"),
            '/' => key.push_str("%2F"),
            other => key.push(other),
        }
    }
    key
}

/// Active scroll viewport key for a given [`FolderViewMode`].
#[must_use]
#[cfg(test)]
pub(crate) const fn active_scroll_key(mode: FolderViewMode) -> &'static str {
    match mode {
        FolderViewMode::Gallery => FOLDER_GALLERY_SCROLL_KEY,
        FolderViewMode::List => FOLDER_LIST_SCROLL_KEY,
    }
}

/// Visual layout mode of the Folder Browser.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum FolderViewMode {
    #[default]
    Gallery,
    List,
}

impl FolderViewMode {
    /// All view modes in toolbar order (`1` / `2`).
    pub(crate) const ALL: [Self; 2] = [Self::Gallery, Self::List];

    /// Zero-based index matching [`Self::ALL`].
    #[must_use]
    pub(crate) const fn index(self) -> usize {
        match self {
            Self::Gallery => 0,
            Self::List => 1,
        }
    }

    /// Converts a zero-based segment index back to a view mode.
    #[cfg(test)]
    #[must_use]
    pub(crate) const fn from_index(index: usize) -> Option<Self> {
        match index {
            0 => Some(Self::Gallery),
            1 => Some(Self::List),
            _ => None,
        }
    }

    /// Localization key in `ui.yml`.
    #[must_use]
    pub(crate) const fn i18n_key(self) -> &'static str {
        match self {
            Self::Gallery => "folders.gallery",
            Self::List => "folders.list",
        }
    }
}

/// Entry ordering within a folder (directories always precede files).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum FolderSort {
    #[default]
    Name,
    Recent,
}

impl FolderSort {
    /// Localization key for the toolbar sort button.
    #[must_use]
    pub(crate) const fn i18n_key(self) -> &'static str {
        match self {
            Self::Name => "folders.by_name",
            Self::Recent => "folders.by_date",
        }
    }

    /// Toggles between [`Self::Name`] and [`Self::Recent`].
    #[must_use]
    pub(crate) const fn toggle(self) -> Self {
        match self {
            Self::Name => Self::Recent,
            Self::Recent => Self::Name,
        }
    }
}

/// Per-folder remembered browsing state restored when revisiting a directory.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct FolderPlace {
    pub mode: FolderViewMode,
    pub sort: FolderSort,
    pub selected: Option<String>,
    pub scroll: f32,
}

/// Semantic kind of one entry displayed in the Folder Browser.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum FolderEntryKind {
    Directory,
    Markdown,
    Pdf,
    Image,
    Media,
    Other,
}

impl FolderEntryKind {
    /// Classifies a workspace [`TreeEntry`] using Pica's canonical file rules.
    #[must_use]
    pub(crate) fn from_tree_entry(entry: &TreeEntry) -> Self {
        match entry.kind {
            EntryKind::Directory => Self::Directory,
            EntryKind::Markdown => Self::Markdown,
            EntryKind::Pdf => Self::Pdf,
            EntryKind::Other => {
                let path = Path::new(&entry.name);
                if let Some(ext) = path.extension().and_then(|e| e.to_str())
                    && (is_raster_extension(ext) || ext.eq_ignore_ascii_case("svg"))
                {
                    return Self::Image;
                }
                if is_importable_media_path(path) {
                    Self::Media
                } else {
                    Self::Other
                }
            }
        }
    }

    /// Short uppercase type tag (retained for tests).
    #[cfg(test)]
    #[allow(dead_code)]
    #[must_use]
    pub(crate) const fn badge(self) -> &'static str {
        match self {
            Self::Directory => "DIR",
            Self::Markdown => "MD",
            Self::Pdf => "PDF",
            Self::Image => "IMG",
            Self::Media => "MEDIA",
            Self::Other => "FILE",
        }
    }

    /// Localized human-readable kind name.
    #[must_use]
    pub(crate) fn label(self) -> String {
        match self {
            Self::Directory => tr("files.folder"),
            Self::Markdown => tr("files.markdown_file"),
            Self::Pdf => tr("folders.pdf"),
            Self::Image => "Image".to_owned(),
            Self::Media => "Media".to_owned(),
            Self::Other => tr("folders.file"),
        }
    }
}

/// One directory or file item listed in the Folder Browser.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FolderEntry {
    pub path: String,
    pub name: String,
    pub kind: FolderEntryKind,
    pub modified: Option<SystemTime>,
    pub modified_label: String,
    pub size_bytes: Option<u64>,
    pub child_count: Option<usize>,
}

/// Semantic kind of one rendered block inside a [`MarkdownExcerpt`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExcerptBlockKind {
    Heading { level: u8 },
    Paragraph,
    ListItem { marker: ListMarker },
    Quote,
    Code,
}

/// Inline formatting range inside an [`ExcerptBlock`]'s UTF-8 text.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) struct ExcerptSpan {
    pub range: Range<usize>,
    pub style: RunStyle,
}

/// One short formatted block in a [`MarkdownExcerpt`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ExcerptBlock {
    pub kind: ExcerptBlockKind,
    pub quoted: bool,
    pub marker: Option<ListMarker>,
    pub text: String,
    #[cfg_attr(not(test), allow(dead_code))]
    pub spans: Vec<ExcerptSpan>,
}

/// Bounded Markdown card excerpt or directory summary (at most 4 blocks).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct MarkdownExcerpt {
    pub blocks: Vec<ExcerptBlock>,
    pub child_count: Option<usize>,
}

/// User intent emitted by the Folder Browser to the enclosing workbench host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FolderAction {
    OpenFolder(String),
    OpenFile { path: String, preview: bool },
    NewNoteInFolder(String),
    ToggleGitIgnored,
}

/// Returns the display name of a workspace root path.
#[must_use]
pub(crate) fn workspace_name(root: &Path) -> String {
    root.file_name()
        .unwrap_or(root.as_os_str())
        .to_string_lossy()
        .into_owned()
}

/// Splits a workspace-relative `folder` path into `(target_path, label)` pairs
/// starting at `("", workspace_name)` for both the Folder Browser header and
/// the Document Location bar.
#[must_use]
pub(crate) fn breadcrumb_segments(folder: &str, workspace_name: &str) -> Vec<(String, String)> {
    let mut segments = vec![(String::new(), workspace_name.to_owned())];
    let mut accumulated = String::new();
    for part in folder.split('/').filter(|part| !part.is_empty()) {
        if !accumulated.is_empty() {
            accumulated.push('/');
        }
        accumulated.push_str(part);
        segments.push((accumulated.clone(), part.to_owned()));
    }
    segments
}

/// Formats a byte count into a compact human-readable label.
#[must_use]
pub(crate) fn format_size_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if b < MIB {
        format!("{:.1} KB", b / KIB)
    } else if b < GIB {
        format!("{:.1} MB", b / MIB)
    } else {
        format!("{:.1} GB", b / GIB)
    }
}

/// Extracts up to 4 formatted blocks from a Markdown prefix (typically at most
/// 8 KiB from [`FileLister::markdown_prefix`]) using Pica's shared CST.
#[must_use]
pub(crate) fn extract_markdown_excerpt(prefix: &str, dialect: DialectFlags) -> MarkdownExcerpt {
    let rope = Rope::from(prefix);
    let tree = SyntaxTree::parse(&rope, dialect);
    let projection =
        ViewportProjection::new(&rope, &tree, ProjectionPolicy::LiveWysiwyg, &[], None);
    let blocks = (0..tree.top_level_count())
        .filter(|&i| tree.top_level_kind(i) != Some(SyntaxKind::BlankLines))
        .filter_map(|i| present_block(&rope, &tree, &projection, i))
        .flat_map(|block| block.leaves)
        .filter_map(|leaf| excerpt_block_from_leaf(&rope, leaf))
        .take(PREVIEW_MAX_BLOCKS)
        .collect();
    MarkdownExcerpt {
        blocks,
        child_count: None,
    }
}

fn excerpt_block_from_leaf(rope: &Rope, leaf: Leaf) -> Option<ExcerptBlock> {
    let (base_kind, code_block) = match leaf.kind {
        LeafKind::Heading { level } => (ExcerptBlockKind::Heading { level }, false),
        LeafKind::Paragraph => (ExcerptBlockKind::Paragraph, false),
        LeafKind::CodeBlock { .. } => (ExcerptBlockKind::Code, true),
        _ => return None,
    };
    let quoted = leaf
        .containers
        .iter()
        .any(|c| matches!(c, Container::Quote | Container::Callout { .. }));
    let marker = leaf
        .containers
        .iter()
        .rev()
        .find_map(|c| match c {
            Container::ListItem { marker, first } => Some((*marker, *first)),
            _ => None,
        })
        .and_then(|(marker, first)| first.then_some(marker));
    let kind = match base_kind {
        ExcerptBlockKind::Paragraph => match marker {
            Some(marker) => ExcerptBlockKind::ListItem { marker },
            None if quoted => ExcerptBlockKind::Quote,
            None => ExcerptBlockKind::Paragraph,
        },
        other => other,
    };

    let mut text = String::new();
    let mut spans = Vec::new();
    let mut remaining = PREVIEW_LINE_CHARS;
    for run in leaf.runs {
        if run
            .style
            .intersects(RunStyle::IMAGE | RunStyle::HTML | RunStyle::SYNTAX)
        {
            continue;
        }
        let fragment = rope.slice(run.range);
        let mut chars = fragment.chars().filter(|&ch| ch != '\r');
        let start = text.len();
        for ch in chars.by_ref().take(remaining) {
            text.push(if ch == '\n' { ' ' } else { ch });
            remaining -= 1;
        }
        if start < text.len() && !run.style.is_empty() {
            spans.push(ExcerptSpan {
                range: start..text.len(),
                style: run.style,
            });
        }
        if chars.next().is_some() {
            text.push('…');
            break;
        }
        if code_block && !text.trim().is_empty() && fragment.contains('\n') {
            break;
        }
    }
    (!text.trim().is_empty()).then_some(ExcerptBlock {
        kind,
        quoted,
        marker,
        text,
        spans,
    })
}

fn normalize_folder(folder: &str) -> String {
    folder
        .split('/')
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("/")
}

fn parent_folder(folder: &str) -> String {
    folder
        .rsplit_once('/')
        .map_or_else(String::new, |(parent, _)| parent.to_owned())
}

fn rebase_relative_path(path: &str, old: &str, new: &str) -> Option<String> {
    let (old, new) = (normalize_folder(old), normalize_folder(new));
    if old.is_empty() {
        return None;
    }
    if path == old {
        return Some(new);
    }
    let rest = path.strip_prefix(&old)?.strip_prefix('/')?;
    Some(if new.is_empty() {
        rest.to_owned()
    } else {
        format!("{new}/{rest}")
    })
}

fn rebase_entry(entry: &mut FolderEntry, old: &str, new: &str) -> bool {
    let Some(rebased) = rebase_relative_path(&entry.path, old, new) else {
        return false;
    };
    if let Some(name) = rebased.rsplit('/').next() {
        entry.name = name.to_owned();
    }
    entry.path = rebased;
    true
}

fn folder_entry_from_tree(root: &Path, entry: &TreeEntry) -> FolderEntry {
    let kind = FolderEntryKind::from_tree_entry(entry);
    let metadata = std::fs::symlink_metadata(root.join(entry.path.as_str())).ok();
    let modified = metadata.as_ref().and_then(|m| m.modified().ok());
    let modified_label = modified
        .map(|t| DateTime::<Local>::from(t).format("%Y-%m-%d").to_string())
        .unwrap_or_default();
    let size_bytes = metadata
        .as_ref()
        .filter(|m| kind != FolderEntryKind::Directory && m.is_file())
        .map(std::fs::Metadata::len);
    FolderEntry {
        path: entry.path.as_str().to_owned(),
        name: entry.name.clone(),
        kind,
        modified,
        modified_label,
        size_bytes,
        child_count: None,
    }
}

fn sort_entries(entries: &mut [FolderEntry], sort: FolderSort) {
    let recent = sort == FolderSort::Recent;
    entries.sort_by_cached_key(|e| {
        (
            e.kind != FolderEntryKind::Directory,
            std::cmp::Reverse(if recent { e.modified } else { None }),
            e.name.to_lowercase(),
            e.name.clone(),
        )
    });
}

fn build_excerpt(
    lister: &FileLister,
    rules: &FolderViewRules,
    dialect: DialectFlags,
    path: &WorkspacePath,
    kind: FolderEntryKind,
) -> MarkdownExcerpt {
    match kind {
        FolderEntryKind::Markdown => lister
            .markdown_prefix(path)
            .map(|prefix| extract_markdown_excerpt(&prefix, dialect))
            .unwrap_or_default(),
        FolderEntryKind::Directory => {
            let Ok(children) = lister.folder_for_browser(Some(path), rules) else {
                return MarkdownExcerpt::default();
            };
            // Prefer README.md / index.md as the curated folder overview, then
            // fall back to the first non-empty Markdown note or child folder index.
            let overview = children
                .iter()
                .find(|c| {
                    c.kind == EntryKind::Markdown
                        && matches!(
                            c.name.to_ascii_lowercase().as_str(),
                            "readme.md" | "index.md"
                        )
                })
                .into_iter()
                .chain(
                    children
                        .iter()
                        .filter(|c| c.kind == EntryKind::Markdown)
                        .take(3),
                )
                .filter_map(|c| {
                    let parsed =
                        extract_markdown_excerpt(&lister.markdown_prefix(&c.path).ok()?, dialect);
                    (!parsed.blocks.is_empty()).then_some(parsed)
                })
                .next();
            let mut excerpt = overview.unwrap_or_else(|| MarkdownExcerpt {
                blocks: children
                    .iter()
                    .take(3)
                    .map(|c| {
                        let clean = c
                            .name
                            .strip_suffix(".md")
                            .or_else(|| c.name.strip_suffix(".MD"))
                            .unwrap_or(&c.name);
                        ExcerptBlock {
                            kind: ExcerptBlockKind::Paragraph,
                            quoted: false,
                            marker: None,
                            text: clean.to_owned(),
                            spans: Vec::new(),
                        }
                    })
                    .collect(),
                child_count: None,
            });
            excerpt.child_count = Some(children.len());
            excerpt
        }
        _ => MarkdownExcerpt::default(),
    }
}

struct PreviewBatchResult {
    generation: u64,
    items: Vec<(String, MarkdownExcerpt)>,
}

/// Complete state of one Folder Browser page: remembered per-folder places,
/// `.picaignore` rules, selection, and bounded async previews.
pub(crate) struct FolderBrowserState {
    pub folder: String,
    pub mode: FolderViewMode,
    pub sort: FolderSort,
    pub show_gitignored: bool,
    pub entries: Vec<FolderEntry>,
    pub selected: Option<usize>,
    pub places: HashMap<String, FolderPlace>,
    pub previews: HashMap<String, MarkdownExcerpt>,
    pub rule_diagnostics: Option<String>,

    preview_lru: VecDeque<String>,
    visible: bool,
    dirty: bool,
    error: Option<String>,
    workspace_name: String,
    workspace_root: Option<PathBuf>,
    file_lister: Option<FileLister>,
    dialect: DialectFlags,
    rules: Option<Arc<FolderViewRules>>,
    current_dir_path: Option<WorkspacePath>,
    workspace_paths: HashMap<String, WorkspacePath>,
    gallery_columns: usize,
    hovered_path: Option<String>,
    visible_range: Range<usize>,
    list_version: u64,
    scroll_live: Live<f32>,
    pending_scroll_restore: Option<f32>,
    preview_tx: Sender<PreviewBatchResult>,
    preview_rx: Receiver<PreviewBatchResult>,
    waker: Option<Waker>,
    preview_generation: u64,
    preview_in_flight: bool,
    open_gesture: FileOpenGesture,
}

impl Default for FolderBrowserState {
    fn default() -> Self {
        Self::empty()
    }
}

impl FolderBrowserState {
    /// Creates an empty, unattached Folder Browser state.
    #[must_use]
    pub(crate) fn empty() -> Self {
        let (preview_tx, preview_rx) = channel();
        Self {
            folder: String::new(),
            mode: FolderViewMode::Gallery,
            sort: FolderSort::Name,
            show_gitignored: false,
            entries: Vec::new(),
            selected: None,
            places: HashMap::new(),
            previews: HashMap::new(),
            rule_diagnostics: None,
            preview_lru: VecDeque::new(),
            visible: false,
            dirty: true,
            error: None,
            workspace_name: String::new(),
            workspace_root: None,
            file_lister: None,
            dialect: DialectFlags::pica(),
            rules: None,
            current_dir_path: None,
            workspace_paths: HashMap::new(),
            gallery_columns: DEFAULT_GALLERY_COLUMNS,
            hovered_path: None,
            visible_range: 0..0,
            list_version: 1,
            scroll_live: Live::new(0.0),
            pending_scroll_restore: None,
            preview_tx,
            preview_rx,
            waker: None,
            preview_generation: 0,
            preview_in_flight: false,
            open_gesture: FileOpenGesture::default(),
        }
    }

    /// Creates a Folder Browser attached to `workspace` at its root folder.
    #[must_use]
    pub(crate) fn new(workspace: &WorkspaceSession) -> Self {
        let mut state = Self::empty();
        state.bind_workspace(workspace);
        state.refresh(workspace);
        state
    }

    /// Creates a Folder Browser bound to `workspace` without scanning disk until
    /// it becomes visible (`set_visible(true)`), keeping startup off the critical path.
    #[must_use]
    pub(crate) fn new_lazy(workspace: &WorkspaceSession, show_gitignored: bool) -> Self {
        let mut state = Self::empty();
        state.bind_workspace(workspace);
        state.show_gitignored = show_gitignored;
        state.dirty = true;
        state
    }

    /// Installs the Rune [`Waker`] so completed background previews wake the UI.
    pub(crate) fn install_waker(&mut self, waker: Waker) {
        self.waker = Some(waker);
    }

    /// Updates single/double-click file open behavior from user settings.
    pub(crate) fn set_open_gesture(&mut self, gesture: FileOpenGesture) {
        self.open_gesture = gesture;
    }

    /// Updates the Gallery grid column count used for keyboard `Up`/`Down` stride.
    #[cfg(test)]
    pub(crate) fn set_gallery_columns(&mut self, columns: usize) {
        self.gallery_columns = columns.clamp(1, 6);
    }

    /// Currently selected entry, if any.
    #[must_use]
    pub(crate) fn selected_entry(&self) -> Option<&FolderEntry> {
        self.selected.and_then(|idx| self.entries.get(idx))
    }

    /// Currently selected entry's workspace-relative path, if any.
    #[must_use]
    pub(crate) fn selected_path(&self) -> Option<&str> {
        self.selected_entry().map(|e| e.path.as_str())
    }

    /// Consumes a pending `(scroll_viewport_key, y_offset)` after navigating into
    /// a folder with a remembered [`FolderPlace`].
    #[cfg(test)]
    pub(crate) fn take_pending_scroll_restore(&mut self) -> Option<(&'static str, f32)> {
        self.pending_scroll_restore
            .take()
            .map(|y| (active_scroll_key(self.mode), y))
    }

    fn bind_workspace(&mut self, workspace: &WorkspaceSession) {
        self.workspace_root = Some(workspace.root().to_path_buf());
        self.workspace_name = workspace_name(workspace.root());
        self.file_lister = Some(workspace.file_lister());
        self.dialect = workspace.config().dialect;
    }

    fn current_scroll(&self) -> f32 {
        let v = self.scroll_live.get();
        if v.is_finite() && v >= 0.0 { v } else { 0.0 }
    }

    /// Navigates into `folder` (`""` for workspace root), saving the outgoing
    /// [`FolderPlace`], restoring any remembered destination [`FolderPlace`],
    /// refreshing entries, and scheduling excerpt previews.
    pub(crate) fn open_folder(&mut self, workspace: &WorkspaceSession, folder: &str) {
        self.bind_workspace(workspace);
        let target = normalize_folder(folder);
        if target != self.folder {
            let mut outgoing_selected = self.selected_path().map(str::to_owned);
            if !target.is_empty() && parent_folder(&target) == self.folder {
                outgoing_selected = Some(target.clone());
            }
            let outgoing = FolderPlace {
                mode: self.mode,
                sort: self.sort,
                selected: outgoing_selected,
                scroll: self.current_scroll(),
            };
            let inherited = self.mode;
            let previous = std::mem::replace(&mut self.folder, target.clone());
            self.places.insert(previous, outgoing);

            let incoming = self.places.remove(&target).unwrap_or(FolderPlace {
                mode: inherited,
                sort: FolderSort::Name,
                selected: None,
                scroll: 0.0,
            });
            self.mode = incoming.mode;
            self.sort = incoming.sort;
            self.scroll_live.snap(incoming.scroll);
            self.pending_scroll_restore = Some(incoming.scroll);
            self.hovered_path = None;
            self.error = None;
            self.refresh_with_preferred_selection(workspace, incoming.selected.as_deref());
        } else if self.error.is_some() || self.dirty || self.entries.is_empty() {
            self.refresh(workspace);
        }
    }

    /// Refreshes rules and entries from disk (call on `FileChanges`,
    /// `.picaignore` edits, or `show_gitignored` changes).
    pub(crate) fn refresh(&mut self, workspace: &WorkspaceSession) {
        self.bind_workspace(workspace);
        let preferred = self.selected_path().map(str::to_owned);
        self.refresh_with_preferred_selection(workspace, preferred.as_deref());
    }

    /// Responds to a workspace [`FileChanges`] batch; refreshes immediately when
    /// visible or defers until next shown.
    pub(crate) fn on_file_changes(
        &mut self,
        workspace: &WorkspaceSession,
        changes: &FileChanges,
    ) -> bool {
        if changes.is_none() {
            return false;
        }
        self.clear_previews();
        self.dirty = true;
        if self.visible {
            self.refresh(workspace);
            true
        } else {
            false
        }
    }

    /// Updates `.gitignore` visibility and refreshes immediately.
    pub(crate) fn set_show_gitignored(&mut self, workspace: &WorkspaceSession, show: bool) {
        if self.show_gitignored != show {
            self.show_gitignored = show;
            self.refresh(workspace);
        }
    }

    fn refresh_with_preferred_selection(
        &mut self,
        workspace: &WorkspaceSession,
        preferred_selected: Option<&str>,
    ) {
        self.current_dir_path = if self.folder.is_empty() {
            None
        } else {
            match workspace.resolve(&self.folder) {
                Ok(path) => Some(path),
                Err(error) => {
                    self.error = Some(error.to_string());
                    self.entries.clear();
                    self.selected = None;
                    self.workspace_paths.clear();
                    self.current_dir_path = None;
                    self.clear_previews();
                    self.list_version = self.list_version.wrapping_add(1);
                    self.dirty = false;
                    return;
                }
            }
        };
        self.refresh_from_lister(preferred_selected);
    }

    fn refresh_from_lister(&mut self, preferred_selected: Option<&str>) {
        let (Some(lister), Some(root)) = (self.file_lister.clone(), self.workspace_root.clone())
        else {
            return;
        };
        let rules = Arc::new(lister.folder_view_rules(self.show_gitignored));
        self.rule_diagnostics = rules.warning().map(str::to_owned);

        match lister.folder_for_browser(self.current_dir_path.as_ref(), &rules) {
            Ok(tree_entries) => {
                self.error = None;
                self.workspace_paths.clear();
                let mut entries = Vec::with_capacity(tree_entries.len());
                for te in &tree_entries {
                    self.workspace_paths
                        .insert(te.path.as_str().to_owned(), te.path.clone());
                    entries.push(folder_entry_from_tree(&root, te));
                }
                sort_entries(&mut entries, self.sort);
                self.entries = entries;
            }
            Err(error) => {
                self.error = Some(error.to_string());
                self.entries.clear();
                self.workspace_paths.clear();
            }
        }

        self.rules = Some(rules);
        self.selected = preferred_selected
            .and_then(|path| self.entries.iter().position(|e| e.path == path))
            .or_else(|| (!self.entries.is_empty()).then_some(0));
        self.clear_previews();
        self.dirty = false;
        self.list_version = self.list_version.wrapping_add(1);
        self.visible_range = 0..self.entries.len().min(PREVIEW_BATCH_SIZE * 3);
        if self.visible {
            self.schedule_initial_previews();
        }
    }

    /// Switches layout mode (Gallery / List) and schedules previews.
    pub(crate) fn set_mode(&mut self, mode: FolderViewMode) -> bool {
        if self.mode == mode {
            return false;
        }
        self.mode = mode;
        self.preview_generation = self.preview_generation.wrapping_add(1);
        self.preview_in_flight = false;
        self.hovered_path = None;
        self.list_version = self.list_version.wrapping_add(1);
        if self.visible {
            self.schedule_initial_previews();
        }
        true
    }

    /// Changes sort order while keeping the selected entry on the same path.
    pub(crate) fn set_sort(&mut self, sort: FolderSort) -> bool {
        if self.sort == sort {
            return false;
        }
        let selected_path = self.selected_path().map(str::to_owned);
        self.sort = sort;
        sort_entries(&mut self.entries, sort);
        self.selected = selected_path
            .and_then(|path| self.entries.iter().position(|e| e.path == path))
            .or_else(|| (!self.entries.is_empty()).then_some(0));
        self.list_version = self.list_version.wrapping_add(1);
        true
    }

    /// Keeps current folder, entries, selection, remembered places, and cached
    /// previews intact across renames/moves from `old` to `new`.
    pub(crate) fn rebase_path(&mut self, old: &str, new: &str) {
        let mut changed = false;
        if let Some(rebased) = rebase_relative_path(&self.folder, old, new) {
            self.folder = rebased;
            self.current_dir_path = None;
            changed = true;
        }
        for entry in &mut self.entries {
            changed |= rebase_entry(entry, old, new);
        }
        for (mut key, mut place) in std::mem::take(&mut self.places) {
            if let Some(rebased) = rebase_relative_path(&key, old, new) {
                key = rebased;
                changed = true;
            }
            if let Some(sel) = place.selected.as_deref()
                && let Some(rebased) = rebase_relative_path(sel, old, new)
            {
                place.selected = Some(rebased);
                changed = true;
            }
            self.places.insert(key, place);
        }
        for (mut key, value) in std::mem::take(&mut self.previews) {
            if let Some(rebased) = rebase_relative_path(&key, old, new) {
                key = rebased;
                changed = true;
            }
            self.previews.insert(key, value);
        }
        for key in &mut self.preview_lru {
            if let Some(rebased) = rebase_relative_path(key, old, new) {
                *key = rebased;
            }
        }
        if let Some(hovered) = self.hovered_path.as_deref()
            && let Some(rebased) = rebase_relative_path(hovered, old, new)
        {
            self.hovered_path = Some(rebased);
        }
        if changed {
            self.workspace_paths.clear();
            self.dirty = true;
            self.list_version = self.list_version.wrapping_add(1);
        }
    }

    /// Shows or hides the Folder Browser. Hiding clears the preview LRU cache
    /// and cancels in-flight preview batches.
    pub(crate) fn set_visible(&mut self, visible: bool) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        if visible {
            if self.dirty && (self.folder.is_empty() || self.current_dir_path.is_some()) {
                let preferred = self.selected_path().map(str::to_owned);
                self.refresh_from_lister(preferred.as_deref());
            } else {
                self.schedule_initial_previews();
            }
        } else {
            self.hovered_path = None;
            self.clear_previews();
        }
    }

    fn clear_previews(&mut self) {
        self.previews.clear();
        self.preview_lru.clear();
        self.preview_generation = self.preview_generation.wrapping_add(1);
        self.preview_in_flight = false;
    }

    fn touch_preview(&mut self, path: &str) {
        if !self.previews.contains_key(path) {
            return;
        }
        if let Some(pos) = self.preview_lru.iter().position(|item| item == path) {
            self.preview_lru.remove(pos);
        }
        self.preview_lru.push_back(path.to_owned());
    }

    fn insert_preview(&mut self, path: String, excerpt: MarkdownExcerpt) {
        if let Some(pos) = self.preview_lru.iter().position(|item| item == &path) {
            self.preview_lru.remove(pos);
        }
        self.preview_lru.push_back(path.clone());
        self.previews.insert(path, excerpt);
        while self.previews.len() > PREVIEW_CAPACITY {
            let Some(evicted) = self.preview_lru.pop_front() else {
                break;
            };
            self.previews.remove(&evicted);
        }
    }

    fn schedule_initial_previews(&mut self) {
        if self.mode == FolderViewMode::Gallery {
            let range = if self.visible_range.is_empty() {
                0..self.entries.len().min(PREVIEW_BATCH_SIZE * 3)
            } else {
                self.visible_range.clone()
            };
            self.request_previews_for_range(range);
        }
    }

    /// Queues an asynchronous batch of up to 4 missing Markdown/directory
    /// excerpts intersecting `range` via [`rune::task::spawn`] + [`Waker`].
    pub(crate) fn request_previews_for_range(&mut self, range: Range<usize>) {
        if !self.visible || self.mode == FolderViewMode::List {
            return;
        }
        let start = range.start.min(self.entries.len());
        let end = range.end.min(self.entries.len());
        self.visible_range = start..end;

        let hot: Vec<String> = (start..end)
            .filter_map(|i| self.entries.get(i))
            .filter(|e| self.previews.contains_key(&e.path))
            .map(|e| e.path.clone())
            .collect();
        for path in hot {
            self.touch_preview(&path);
        }

        if self.preview_in_flight {
            return;
        }
        let (Some(lister), Some(rules)) = (self.file_lister.clone(), self.rules.clone()) else {
            return;
        };
        let batch: Vec<(String, WorkspacePath, FolderEntryKind)> = (start..end)
            .filter_map(|i| self.entries.get(i))
            .filter(|e| {
                matches!(
                    e.kind,
                    FolderEntryKind::Markdown | FolderEntryKind::Directory
                )
            })
            .filter(|e| !self.previews.contains_key(&e.path))
            .filter_map(|e| {
                let ws_path = self.workspace_paths.get(&e.path)?.clone();
                Some((e.path.clone(), ws_path, e.kind))
            })
            .take(PREVIEW_BATCH_SIZE)
            .collect();
        if batch.is_empty() {
            return;
        }

        let (dialect, generation) = (self.dialect, self.preview_generation);
        let (sender, waker) = (self.preview_tx.clone(), self.waker.clone());
        self.preview_in_flight = true;
        if rune::task::spawn("pica-folder-previews", move || {
            let items = batch
                .into_iter()
                .map(|(path, ws_path, kind)| {
                    (
                        path,
                        build_excerpt(&lister, &rules, dialect, &ws_path, kind),
                    )
                })
                .collect();
            if sender
                .send(PreviewBatchResult { generation, items })
                .is_ok()
                && let Some(waker) = &waker
            {
                waker();
            }
        })
        .is_err()
        {
            self.preview_in_flight = false;
        }
    }

    /// Drains finished background preview batches into the LRU cache and queues
    /// the next batch of 4 for any remaining visible cards.
    pub(crate) fn poll(&mut self) -> bool {
        let mut changed = false;
        while let Ok(batch) = self.preview_rx.try_recv() {
            if batch.generation != self.preview_generation || !self.visible {
                if batch.generation == self.preview_generation {
                    self.preview_in_flight = false;
                }
                continue;
            }
            self.preview_in_flight = false;
            for (path, excerpt) in batch.items {
                if let Some(count) = excerpt.child_count
                    && let Some(entry) = self.entries.iter_mut().find(|e| e.path == path)
                {
                    entry.child_count = Some(count);
                }
                self.insert_preview(path, excerpt);
                changed = true;
            }
        }
        if changed && self.visible && !self.preview_in_flight {
            self.schedule_initial_previews();
        }
        changed
    }

    /// Handles keyboard navigation (`1`/`2`, arrows, `Home`/`End`, `Enter`,
    /// `Backspace`).
    #[cfg(test)]
    pub(crate) fn handle_key(&mut self, event: &KeyEvent) -> Option<FolderAction> {
        self.dispatch_key(event).1
    }

    fn dispatch_key(&mut self, event: &KeyEvent) -> (bool, Option<FolderAction>) {
        if event.mods.cmd
            || event.mods.alt
            || event.mods.ctrl
            || event.mods.logo
            || event.mods.shift
        {
            return (false, None);
        }
        match &event.key {
            Key::Text(s) if s == "1" => {
                self.set_mode(FolderViewMode::Gallery);
                (true, None)
            }
            Key::Text(s) if s == "2" => {
                self.set_mode(FolderViewMode::List);
                (true, None)
            }
            Key::Enter => (true, self.activate_selected()),
            Key::Backspace => (true, self.go_parent_action()),
            Key::Up | Key::Down | Key::Left | Key::Right | Key::Home | Key::End => {
                if self.entries.is_empty() {
                    return (true, None);
                }
                let last = self.entries.len() - 1;
                let current = self.selected.unwrap_or(0).min(last);
                let stride = if self.mode == FolderViewMode::Gallery {
                    self.gallery_columns.max(1)
                } else {
                    1
                };
                let next = match event.key {
                    Key::Up => current.saturating_sub(stride),
                    Key::Down => current.saturating_add(stride).min(last),
                    Key::Left => current.saturating_sub(1),
                    Key::Right => current.saturating_add(1).min(last),
                    Key::Home => 0,
                    _ => last,
                };
                self.selected = Some(next);
                (true, None)
            }
            _ => (false, None),
        }
    }

    fn go_parent_action(&self) -> Option<FolderAction> {
        (!self.folder.is_empty()).then(|| FolderAction::OpenFolder(parent_folder(&self.folder)))
    }

    fn activate_selected(&self) -> Option<FolderAction> {
        let entry = self.selected_entry().or_else(|| self.entries.first())?;
        Some(match entry.kind {
            FolderEntryKind::Directory => FolderAction::OpenFolder(entry.path.clone()),
            _ => FolderAction::OpenFile {
                path: entry.path.clone(),
                preview: false,
            },
        })
    }

    /// Selects `path` and returns the [`FolderAction`] triggered by a single or
    /// double click under the active [`FileOpenGesture`].
    pub(crate) fn click_entry(&mut self, path: &str, double_click: bool) -> Option<FolderAction> {
        let index = self.entries.iter().position(|e| e.path == path)?;
        self.selected = Some(index);
        let kind = self.entries[index].kind;
        if double_click {
            return Some(match kind {
                FolderEntryKind::Directory => FolderAction::OpenFolder(path.to_owned()),
                _ => FolderAction::OpenFile {
                    path: path.to_owned(),
                    preview: false,
                },
            });
        }
        if self.open_gesture == FileOpenGesture::DoubleClick {
            return None;
        }
        if kind == FolderEntryKind::Directory {
            return Some(FolderAction::OpenFolder(path.to_owned()));
        }
        Some(FolderAction::OpenFile {
            path: path.to_owned(),
            preview: self.open_gesture == FileOpenGesture::Preview,
        })
    }
}

/// Builds the complete Rune-native Folder Browser view (header + Gallery / List
/// layout).
pub(crate) fn view<S: 'static>(
    state: &S,
    theme: WorkbenchTheme,
    read: impl Fn(&S) -> &FolderBrowserState + Clone + 'static,
    write: impl Fn(&mut S) -> &mut FolderBrowserState + Clone + 'static,
    on_action: impl Fn(&mut S, FolderAction, &mut Tx) + Clone + 'static,
) -> El {
    let browser = read(state);
    let kit = theme.kit();
    let header = header_view(browser, theme, &kit, write.clone(), on_action.clone());

    let content = if let Some(err) = &browser.error {
        error_view(err, &browser.folder, theme, &kit, on_action.clone())
    } else if browser.entries.is_empty() {
        empty_folder_view(&browser.folder, theme, &kit, on_action.clone())
    } else {
        match browser.mode {
            FolderViewMode::Gallery => {
                gallery_view(browser, theme, kit, read, write.clone(), on_action.clone())
            }
            FolderViewMode::List => {
                list_view(browser, theme, kit, read, write.clone(), on_action.clone())
            }
        }
    };

    col()
        .key(FOLDER_BROWSER_KEY)
        .role("region")
        .label(tr("folders.title"))
        .focusable(true)
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .px(20.0)
        .py(16.0)
        .gap(12.0)
        .fill(theme.canvas)
        .on_key(move |s: &mut S, ev: &KeyEvent, tx: &mut Tx| {
            let (consumed, action, selected_path) = {
                let fb = write(s);
                let (consumed, action) = fb.dispatch_key(ev);
                (consumed, action, fb.selected_path().map(str::to_owned))
            };
            if let Some(action) = action {
                on_action(s, action, tx);
            } else if consumed && let Some(path) = selected_path {
                tx.scroll_into_view(entry_key(&path));
            }
            consumed
        })
        .child(header)
        .child(content)
}

fn count_label(count: usize) -> String {
    i18n::text(
        "folders.count",
        &[("count".into(), count.to_string())],
        "%{count} items",
    )
}

fn entry_icon_el(kind: FolderEntryKind, size: f32, theme: WorkbenchTheme) -> El {
    let (glyph, color) = match kind {
        FolderEntryKind::Directory => (
            &glyphs::FOLDER,
            theme.accent.alpha(if theme.dark { 0.86 } else { 0.82 }),
        ),
        FolderEntryKind::Markdown => (&glyphs::FILE_TEXT, theme.muted),
        FolderEntryKind::Image => (&glyphs::FILE_IMAGE, theme.muted),
        FolderEntryKind::Pdf | FolderEntryKind::Media | FolderEntryKind::Other => {
            (&glyphs::FILE, theme.muted)
        }
    };
    icon(glyph, size).color(color).shrink_by(0.0).a11y_hidden()
}

fn wire_entry_clicks<S: 'static>(
    element: El,
    path: String,
    write: impl Fn(&mut S) -> &mut FolderBrowserState + Clone + 'static,
    on_action: impl Fn(&mut S, FolderAction, &mut Tx) + Clone + 'static,
) -> El {
    let (p1, w1, a1) = (path.clone(), write.clone(), on_action.clone());
    element
        .on_press_tx(move |s: &mut S, tx: &mut Tx| {
            if let Some(action) = w1(s).click_entry(&p1, false) {
                a1(s, action, tx);
            }
        })
        .on_double_press_tx(move |s: &mut S, tx: &mut Tx| {
            if let Some(action) = write(s).click_entry(&path, true) {
                on_action(s, action, tx);
            }
        })
}

fn header_view<S: 'static>(
    browser: &FolderBrowserState,
    theme: WorkbenchTheme,
    kit: &Kit,
    write: impl Fn(&mut S) -> &mut FolderBrowserState + Clone + 'static,
    on_action: impl Fn(&mut S, FolderAction, &mut Tx) + Clone + 'static,
) -> El {
    let mut crumbs = row()
        .key("folder-breadcrumbs")
        .grow(1.0)
        .min_w(0.0)
        .items_center()
        .gap(4.0)
        .flex_wrap();
    if !browser.folder.is_empty() {
        let (up_target, up_action) = (parent_folder(&browser.folder), on_action.clone());
        crumbs = crumbs.child(
            Button::new("↑")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .help(tr("folders.up"))
                .on_press_tx(move |s: &mut S, tx: &mut Tx| {
                    up_action(s, FolderAction::OpenFolder(up_target.clone()), tx);
                })
                .build(kit)
                .key(FOLDER_UP_KEY),
        );
    }

    let root_label = if browser.workspace_name.is_empty() {
        tr("files.workspace_root")
    } else {
        browser.workspace_name.clone()
    };
    let segments = breadcrumb_segments(&browser.folder, &root_label);
    let last_idx = segments.len().saturating_sub(1);
    for (idx, (path, label)) in segments.into_iter().enumerate() {
        if idx > 0 {
            crumbs = crumbs.child(text("›").font(theme.detail).color(theme.muted));
        }
        if idx == last_idx {
            crumbs = crumbs.child(
                text(label)
                    .key(format!("folder-crumb-{idx}"))
                    .font(TextStyle::new(15.0, 620.0).lh(20.0))
                    .color(theme.ink)
                    .truncate(),
            );
        } else {
            let click_action = on_action.clone();
            crumbs = crumbs.child(
                Button::new(label)
                    .variant(ButtonVariant::GhostMuted)
                    .control_size(ControlSize::Small)
                    .on_press_tx(move |s: &mut S, tx: &mut Tx| {
                        click_action(s, FolderAction::OpenFolder(path.clone()), tx);
                    })
                    .build(kit)
                    .key(format!("folder-crumb-{idx}")),
            );
        }
    }

    let (new_folder, new_action) = (browser.folder.clone(), on_action.clone());
    let new_note_btn = Button::new(tr("workbench.new_note"))
        .variant(ButtonVariant::Submit)
        .control_size(ControlSize::Small)
        .on_press_tx(move |s: &mut S, tx: &mut Tx| {
            new_action(s, FolderAction::NewNoteInFolder(new_folder.clone()), tx);
        })
        .build(kit)
        .key(FOLDER_NEW_NOTE_KEY);

    let count_text = text(count_label(browser.entries.len()))
        .key("folder-item-count")
        .font(TextStyle::new(11.5, 440.0).lh(15.0))
        .color(theme.muted);

    let gitignore_label = tr(if browser.show_gitignored {
        "media_vault.folder_hide_ignored"
    } else {
        "media_vault.folder_show_ignored"
    });
    let gitignore_btn = row()
        .key(FOLDER_GITIGNORED_KEY)
        .role("button")
        .label(gitignore_label.clone())
        .checked(browser.show_gitignored)
        .focusable(true)
        .h(24.0)
        .px(8.0)
        .gap(5.0)
        .items_center()
        .radius(6.0)
        .cursor(Cursor::Pointer)
        .fill(if browser.show_gitignored {
            theme.active_tab
        } else {
            Color::TRANSPARENT
        })
        .hover_fill(theme.hover)
        .help(tr(if browser.show_gitignored {
            "files.hide_gitignored"
        } else {
            "files.show_gitignored"
        }))
        .on_press_tx(move |s: &mut S, tx: &mut Tx| on_action(s, FolderAction::ToggleGitIgnored, tx))
        .child(
            icon(
                if browser.show_gitignored {
                    &glyphs::EYE
                } else {
                    &glyphs::EYE_OFF
                },
                12.0,
            )
            .color(if browser.show_gitignored {
                theme.ink
            } else {
                theme.muted
            })
            .a11y_hidden(),
        )
        .child(
            text(gitignore_label)
                .font(TextStyle::new(11.5, 440.0).lh(15.0))
                .color(if browser.show_gitignored {
                    theme.ink
                } else {
                    theme.muted
                })
                .a11y_hidden(),
        );

    // Pure-tonal borderless segmented switcher (sleek 11.5px, recessed tray + lifted active pill).
    let mut mode_switch = row()
        .key(FOLDER_MODE_SWITCH_KEY)
        .role("radiogroup")
        .label(tr("folders.title"))
        .h(26.0)
        .px(2.0)
        .py(2.0)
        .gap(2.0)
        .items_center()
        .radius(7.0)
        .fill(theme.sunken);
    for mode in FolderViewMode::ALL {
        let active = browser.mode == mode;
        let label = tr(mode.i18n_key());
        let mode_write = write.clone();
        mode_switch = mode_switch.child(
            row()
                .key(format!("folder-mode-{}", mode.index()))
                .role("radio")
                .label(label.clone())
                .checked(active)
                .focusable(true)
                .h(22.0)
                .px(10.0)
                .center()
                .radius(5.0)
                .cursor(Cursor::Pointer)
                .fill(if active {
                    if theme.dark {
                        theme.raised
                    } else {
                        theme.paper
                    }
                } else {
                    Color::TRANSPARENT
                })
                .hover_fill(if active {
                    if theme.dark {
                        theme.raised
                    } else {
                        theme.paper
                    }
                } else {
                    theme.hover
                })
                .on_press(move |s: &mut S| {
                    mode_write(s).set_mode(mode);
                })
                .child(
                    text(label)
                        .font(TextStyle::new(11.5, if active { 540.0 } else { 420.0 }).lh(15.0))
                        .color(if active { theme.ink } else { theme.muted })
                        .a11y_hidden(),
                ),
        );
    }

    let sort_label = tr(browser.sort.i18n_key());
    let sort_btn = row()
        .key(FOLDER_SORT_KEY)
        .role("button")
        .label(sort_label.clone())
        .focusable(true)
        .h(26.0)
        .px(10.0)
        .center()
        .radius(6.0)
        .cursor(Cursor::Pointer)
        .fill(theme.sunken)
        .hover_fill(theme.hover)
        .on_press(move |s: &mut S| {
            let fb = write(s);
            fb.set_sort(fb.sort.toggle());
        })
        .child(
            text(sort_label)
                .font(TextStyle::new(11.5, 440.0).lh(15.0))
                .color(theme.muted)
                .a11y_hidden(),
        );

    let mut header = col()
        .key("folder-header")
        .w_full()
        .gap(8.0)
        .pb(10.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.45))
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(10.0)
                .child(crumbs)
                .child(new_note_btn),
        )
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .flex_wrap()
                .gap(8.0)
                .child(
                    row()
                        .items_center()
                        .gap(10.0)
                        .child(count_text)
                        .child(gitignore_btn),
                )
                .child(
                    row()
                        .items_center()
                        .gap(8.0)
                        .child(mode_switch)
                        .child(sort_btn),
                ),
        );

    if let Some(diag) = &browser.rule_diagnostics {
        let warning = i18n::text(
            "folders.rules_warning",
            &[("error".into(), diag.clone())],
            "Check .picaignore",
        );
        header = header.child(
            row()
                .key("folder-rules-warning")
                .w_full()
                .px(10.0)
                .py(6.0)
                .radius(6.0)
                .fill(theme.warning.alpha(if theme.dark { 0.14 } else { 0.10 }))
                .border(1.0, theme.warning.alpha(0.35))
                .child(
                    text(warning)
                        .font(theme.detail)
                        .color(theme.warning)
                        .wrap_anywhere(),
                ),
        );
    }
    header
}

fn gallery_view<S: 'static>(
    browser: &FolderBrowserState,
    theme: WorkbenchTheme,
    kit: Kit,
    read: impl Fn(&S) -> &FolderBrowserState + Clone + 'static,
    write: impl Fn(&mut S) -> &mut FolderBrowserState + Clone + 'static,
    on_action: impl Fn(&mut S, FolderAction, &mut Tx) + Clone + 'static,
) -> El {
    let (count, version) = (browser.entries.len(), browser.list_version);
    let selected_key = browser.selected_path().map(entry_key);
    let scroll_live = browser.scroll_live.clone();
    let (key_read, build_write, vis_write) = (read.clone(), write.clone(), write);

    col()
        .key(FOLDER_GALLERY_SCROLL_KEY)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .on_scroll_offset(move |pos| {
            scroll_live.set(pos.offset[1].max(0.0));
        })
        .child(
            col()
                .key(FOLDER_GRID_KEY)
                .w_full()
                .pt(6.0)
                .pb(16.0)
                .gaps(14.0, 14.0)
                .virtual_overscan(1.0, 0.5)
                .virtual_rows_version(version)
                .virtual_selected_row(selected_key.as_deref())
                .virtual_grid(
                    count,
                    (GALLERY_CARD_WIDTH, GALLERY_CARD_HEIGHT),
                    move |s: &S, i: usize| match key_read(s).entries.get(i) {
                        Some(entry) => Cow::Owned(entry_key(&entry.path)),
                        None => Cow::Owned(format!("folder-grid-missing-{i}")),
                    },
                    move |s: &S, i: usize| {
                        let fb = read(s);
                        match fb.entries.get(i) {
                            Some(entry) => gallery_card(
                                fb,
                                entry,
                                theme,
                                &kit,
                                build_write.clone(),
                                on_action.clone(),
                            ),
                            None => el().size(GALLERY_CARD_WIDTH, GALLERY_CARD_HEIGHT),
                        }
                    },
                )
                .on_visible_rows(move |s: &mut S, range: Range<usize>| {
                    vis_write(s).request_previews_for_range(range);
                    false
                }),
        )
}

fn gallery_card<S: 'static>(
    browser: &FolderBrowserState,
    entry: &FolderEntry,
    theme: WorkbenchTheme,
    _kit: &Kit,
    write: impl Fn(&mut S) -> &mut FolderBrowserState + Clone + 'static,
    on_action: impl Fn(&mut S, FolderAction, &mut Tx) + Clone + 'static,
) -> El {
    let selected = browser.selected_path() == Some(entry.path.as_str());
    let hovered = browser.hovered_path.as_deref() == Some(entry.path.as_str());
    let excerpt = browser.previews.get(&entry.path);
    let is_dir = entry.kind == FolderEntryKind::Directory;

    let meta_right = if is_dir {
        entry
            .child_count
            .or_else(|| excerpt.and_then(|ex| ex.child_count))
            .map(count_label)
    } else {
        entry.size_bytes.map(format_size_bytes)
    };

    let mut card_header = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(7.0)
        .child(entry_icon_el(entry.kind, 15.0, theme))
        .child(
            text(&entry.name)
                .grow(1.0)
                .min_w(0.0)
                .font(TextStyle::new(13.0, 580.0).lh(18.0))
                .color(theme.ink)
                .truncate(),
        );
    if let Some(meta) = meta_right {
        card_header = card_header.child(
            text(meta)
                .shrink_by(0.0)
                .font(TextStyle::new(11.0, 420.0).lh(15.0))
                .color(theme.muted.alpha(0.82)),
        );
    }

    // Pure-tonal borderless card elevation: calm surface step over canvas,
    // zero loud accent rims or heavy outlines.
    let card_fill = if selected {
        if theme.dark {
            oklch(0.268, 0.008, 255.0)
        } else {
            theme.active_tab
        }
    } else if theme.dark {
        oklch(0.228, 0.006, 255.0)
    } else {
        theme.paper
    };
    let card_hover = if theme.dark {
        oklch(0.256, 0.007, 255.0)
    } else {
        oklch(1.000, 0.000, 255.0)
    };
    let shadow = Shadow {
        x: 0.0,
        y: 1.5,
        blur: if theme.dark { 8.0 } else { 10.0 },
        spread: -2.0,
        color: Color::BLACK.alpha(if theme.dark { 0.22 } else { 0.055 }),
        inset: false,
    };

    let mut body = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(16.0)
        .py(14.0)
        .gap(8.0)
        .radius(10.0)
        .fill(card_fill)
        .hover_fill(card_hover)
        .box_shadow(shadow)
        .clip_rounded(10.0)
        .child(card_header);

    if selected {
        body = body.border(
            1.0,
            theme.accent.alpha(if theme.dark { 0.48 } else { 0.42 }),
        );
    }

    if let Some(ex) = excerpt
        && !ex.blocks.is_empty()
    {
        body = body.child(excerpt_view(ex, Some(&entry.name), theme));
    } else if !is_dir && !entry.modified_label.is_empty() {
        body = body.child(
            col().grow(1.0).justify_end().child(
                text(&entry.modified_label)
                    .font(TextStyle::new(11.0, 420.0).lh(15.0))
                    .color(theme.muted.alpha(0.78)),
            ),
        );
    }

    let _ = hovered;
    wire_entry_clicks(
        col()
            .role("button")
            .label(entry.name.clone())
            .size(GALLERY_CARD_WIDTH, GALLERY_CARD_HEIGHT)
            .cursor(Cursor::Pointer)
            .hover_motion(Spring::snappy(0.18, 0.0), Spring::smooth(0.22, 0.0))
            .press_scale(0.985),
        entry.path.clone(),
        write,
        on_action,
    )
    .child(body)
}

fn virtual_entry_list<S: 'static>(
    browser: &FolderBrowserState,
    scroll_key: &'static str,
    list_key: &'static str,
    row_height: f32,
    read: impl Fn(&S) -> &FolderBrowserState + Clone + 'static,
    build_row: impl Fn(&FolderBrowserState, &FolderEntry) -> El + 'static,
) -> El {
    let (count, version) = (browser.entries.len(), browser.list_version);
    let selected_key = browser.selected_path().map(entry_key);
    let scroll_live = browser.scroll_live.clone();
    let key_read = read.clone();

    col()
        .key(scroll_key)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .on_scroll_offset(move |pos| {
            scroll_live.set(pos.offset[1].max(0.0));
        })
        .child(
            col()
                .key(list_key)
                .w_full()
                .gap(2.0)
                .growth(GrowthSpec::default())
                .virtual_overscan(1.0, 0.5)
                .virtual_rows_version(version)
                .virtual_selected_row(selected_key.as_deref())
                .virtual_rows(
                    count,
                    row_height,
                    move |s: &S, i: usize| match key_read(s).entries.get(i) {
                        Some(entry) => Cow::Owned(entry_key(&entry.path)),
                        None => Cow::Owned(format!("folder-row-missing-{i}")),
                    },
                    move |s: &S, i: usize| {
                        let fb = read(s);
                        match fb.entries.get(i) {
                            Some(entry) => build_row(fb, entry),
                            None => el().w_full().h(row_height),
                        }
                    },
                ),
        )
}

fn list_view<S: 'static>(
    browser: &FolderBrowserState,
    theme: WorkbenchTheme,
    _kit: Kit,
    read: impl Fn(&S) -> &FolderBrowserState + Clone + 'static,
    write: impl Fn(&mut S) -> &mut FolderBrowserState + Clone + 'static,
    on_action: impl Fn(&mut S, FolderAction, &mut Tx) + Clone + 'static,
) -> El {
    let column_headers = row()
        .key("folder-list-header")
        .w_full()
        .h(28.0)
        .px(10.0)
        .gap(10.0)
        .items_center()
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule)
        .child(
            text(tr("folders.name"))
                .grow(1.0)
                .font(theme.detail)
                .color(theme.muted),
        )
        .child(
            text(tr("folders.kind"))
                .w(104.0)
                .font(theme.detail)
                .color(theme.muted),
        )
        .child(
            text(tr("media_vault.folder_size_col"))
                .w(76.0)
                .font(theme.detail)
                .color(theme.muted),
        )
        .child(
            text(tr("folders.modified"))
                .w(88.0)
                .font(theme.detail)
                .color(theme.muted),
        );

    let mono_detail = TextStyle::new(12.0, 400.0).lh(18.0).mono();
    let rows = virtual_entry_list(
        browser,
        FOLDER_LIST_SCROLL_KEY,
        FOLDER_LIST_KEY,
        LIST_ROW_HEIGHT,
        read,
        move |fb, entry| {
            let selected = fb.selected_path() == Some(entry.path.as_str());
            let size_text = if entry.kind == FolderEntryKind::Directory {
                entry
                    .child_count
                    .map_or_else(|| "—".to_owned(), |n| n.to_string())
            } else {
                entry
                    .size_bytes
                    .map_or_else(|| "—".to_owned(), format_size_bytes)
            };
            wire_entry_clicks(
                row()
                    .role("option")
                    .label(entry.name.clone())
                    .w_full()
                    .h(LIST_ROW_HEIGHT)
                    .px(10.0)
                    .gap(10.0)
                    .radius(6.0)
                    .items_center()
                    .cursor(Cursor::Pointer)
                    .fill(if selected {
                        theme.active_tab
                    } else {
                        Color::TRANSPARENT
                    })
                    .hover_fill(theme.hover)
                    .child(entry_icon_el(entry.kind, 14.0, theme))
                    .child(
                        text(&entry.name)
                            .grow(1.0)
                            .min_w(0.0)
                            .font(theme.tree_row_font(selected))
                            .color(theme.ink)
                            .truncate(),
                    )
                    .child(
                        text(entry.kind.label())
                            .w(104.0)
                            .font(theme.detail)
                            .color(theme.muted)
                            .truncate(),
                    )
                    .child(text(size_text).w(76.0).font(mono_detail).color(theme.muted))
                    .child(
                        text(&entry.modified_label)
                            .w(88.0)
                            .font(mono_detail)
                            .color(theme.muted),
                    ),
                entry.path.clone(),
                write.clone(),
                on_action.clone(),
            )
        },
    );

    col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(4.0)
        .child(column_headers)
        .child(rows)
}

fn strip_numeric_prefix(name: &str) -> &str {
    let trimmed = name.trim();
    let stripped = trimmed
        .trim_start_matches(|c: char| c.is_ascii_digit())
        .trim_start_matches(['-', '_', '.', ' ']);
    if stripped.is_empty() {
        trimmed
    } else {
        stripped
    }
}

fn excerpt_view(excerpt: &MarkdownExcerpt, card_title: Option<&str>, theme: WorkbenchTheme) -> El {
    // Drop a leading heading that repeats the folder's own title (e.g.
    // `01-计算机系统导论` -> `# 计算机系统导论`) and cap at 3 calm lines.
    let norm_title = card_title
        .map(|t| strip_numeric_prefix(t.strip_suffix(".md").unwrap_or(t)).to_ascii_lowercase());
    let filtered: Vec<&ExcerptBlock> = excerpt
        .blocks
        .iter()
        .enumerate()
        .filter(|(idx, block)| {
            if *idx == 0
                && excerpt.blocks.len() > 1
                && let Some(title) = norm_title.as_deref()
            {
                let blk = strip_numeric_prefix(&block.text).to_ascii_lowercase();
                if blk == title || (!title.is_empty() && blk.contains(title)) {
                    return false;
                }
            }
            true
        })
        .take(3)
        .map(|(_, b)| b)
        .collect();

    let wrap_prose = filtered.len() <= 2;
    let mut stack = col().w_full().min_w(0.0).min_h(0.0).pt(2.0).gap(4.0);
    for block in filtered {
        stack = stack.child(excerpt_block_view(block, wrap_prose, theme));
    }
    stack
}

fn excerpt_block_view(block: &ExcerptBlock, wrap_prose: bool, theme: WorkbenchTheme) -> El {
    let is_heading = matches!(block.kind, ExcerptBlockKind::Heading { .. });
    let is_code = matches!(block.kind, ExcerptBlockKind::Code);
    let base_font = if is_code {
        TextStyle::new(11.0, 400.0).lh(16.0).mono()
    } else if is_heading {
        TextStyle::new(11.5, 520.0).lh(17.0)
    } else {
        TextStyle::new(11.5, 400.0).lh(17.5)
    };

    // Keep Gallery card thumbnails serene and uniform — avoid loud link splashes.
    let mut content = text(&block.text)
        .grow(1.0)
        .min_w(0.0)
        .font(base_font)
        .color(if is_heading {
            theme.ink.alpha(0.84)
        } else {
            theme.muted.alpha(0.92)
        });
    content = if wrap_prose && !is_heading && block.marker.is_none() {
        content.wrap_anywhere().max_lines(2)
    } else {
        content.truncate()
    };

    let marker_label = block.marker.map(|m| match m {
        ListMarker::Bullet => "•".to_owned(),
        ListMarker::Ordered { number, delimiter } => format!("{number}{delimiter}"),
        ListMarker::Task { checked, .. } => if checked { "☑" } else { "☐" }.to_owned(),
    });
    let mut line = row().w_full().min_w(0.0).gap(5.0).items_start();
    if block.quoted {
        line = line
            .pl(7.0)
            .border_sides([0.0, 0.0, 0.0, 1.5], theme.rule.alpha(0.85));
    }
    if let Some(marker) = marker_label {
        line = line.child(text(marker).font(base_font).color(theme.muted.alpha(0.75)));
    }
    line.child(content)
}

fn empty_folder_view<S: 'static>(
    folder: &str,
    theme: WorkbenchTheme,
    kit: &Kit,
    on_action: impl Fn(&mut S, FolderAction, &mut Tx) + Clone + 'static,
) -> El {
    let target = folder.to_owned();
    col()
        .key("folder-empty")
        .w_full()
        .grow(1.0)
        .py(28.0)
        .gap(12.0)
        .items_start()
        .child(text(tr("folders.empty")).font(theme.ui).color(theme.muted))
        .child(
            Button::new(tr("workbench.new_note"))
                .variant(ButtonVariant::Submit)
                .control_size(ControlSize::Regular)
                .on_press_tx(move |s: &mut S, tx: &mut Tx| {
                    on_action(s, FolderAction::NewNoteInFolder(target.clone()), tx);
                })
                .build(kit)
                .key("folder-empty-new-note"),
        )
}

fn error_view<S: 'static>(
    error: &str,
    folder: &str,
    theme: WorkbenchTheme,
    kit: &Kit,
    on_action: impl Fn(&mut S, FolderAction, &mut Tx) + Clone + 'static,
) -> El {
    let target = folder.to_owned();
    col()
        .key("folder-error")
        .w_full()
        .py(20.0)
        .gap(10.0)
        .items_start()
        .child(
            text(error)
                .font(theme.ui)
                .color(theme.error)
                .wrap_anywhere(),
        )
        .child(
            Button::new(tr("folders.retry"))
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .on_press_tx(move |s: &mut S, tx: &mut Tx| {
                    on_action(s, FolderAction::OpenFolder(target.clone()), tx);
                })
                .build(kit)
                .key("folder-retry"),
        )
}

#[cfg(test)]
#[path = "folders_tests.rs"]
mod tests;
