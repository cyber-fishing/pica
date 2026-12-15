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

mod excerpt;
mod state;
mod state_previews;
mod types;
mod view;
mod view_items;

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
pub(crate) const FOLDER_BACK_KEY: &str = "folder-go-back";
pub(crate) const FOLDER_FORWARD_KEY: &str = "folder-go-forward";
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

#[allow(unused_imports)]
pub(crate) use self::excerpt::extract_markdown_excerpt;
#[allow(unused_imports)]
pub(crate) use self::state::FolderBrowserState;
#[allow(unused_imports)]
pub(crate) use self::types::{
    ExcerptBlock, ExcerptBlockKind, ExcerptSpan, FolderAction, FolderEntry, FolderEntryKind,
    FolderPlace, FolderSort, FolderViewMode, MarkdownExcerpt, breadcrumb_segments, workspace_name,
};
#[cfg(test)]
#[allow(unused_imports)]
pub(crate) use self::view::view;
#[allow(unused_imports)]
pub(crate) use self::view::view_with_nav;
/// Formats a byte count into a compact human-readable label.
#[allow(unused_imports)]
pub(crate) use crate::ui_kit::format_bytes as format_size_bytes;

/// Active scroll viewport key for a given [`FolderViewMode`].
#[must_use]
pub(crate) const fn active_scroll_key(mode: FolderViewMode) -> &'static str {
    match mode {
        FolderViewMode::Gallery => FOLDER_GALLERY_SCROLL_KEY,
        FolderViewMode::List => FOLDER_LIST_SCROLL_KEY,
    }
}

#[cfg(test)]
#[allow(unused_imports)]
use {
    crate::i18n::{self, tr},
    crate::theme::WorkbenchTheme,
    pica_editor::{ListMarker, RunStyle},
    pica_markdown::DialectFlags,
    pica_settings::FileOpenGesture,
    pica_workspace::{
        EntryKind, FileChanges, FileLister, FolderViewRules, TreeEntry, WorkspacePath,
        WorkspaceSession,
    },
    rune::{
        Color, Cursor, El, GrowthSpec, Key, KeyEvent, Live, ScrollSpec, Shadow, Spring, Tx, Waker,
        col, el, icon, oklch, row, text,
    },
    rune_kit::{Button, ButtonVariant, ControlSize, Kit, glyphs},
    std::borrow::Cow,
    std::collections::{HashMap, VecDeque},
    std::ops::Range,
    std::path::{Path, PathBuf},
    std::sync::Arc,
    std::time::SystemTime,
};

#[cfg(test)]
#[path = "../folders_tests.rs"]
mod tests;
