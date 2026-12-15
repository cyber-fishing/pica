use std::ops::Range;
use std::path::Path;
use std::time::SystemTime;

use pica_editor::{ListMarker, RunStyle};
use pica_media::is_raster_extension;
use pica_workspace::{EntryKind, TreeEntry, is_importable_media_path};

use crate::i18n::tr;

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
    GoBack,
    GoForward,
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
