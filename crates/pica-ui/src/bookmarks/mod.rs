//! Line-level reading bookmarks popover, Outline bookmarks strip, and quiet
//! `#583` editorial in-document bookmark indicators.
//!
//! Pure `L2` domain module: depends only on `pica_workspace`, `rune`, `rune_kit`,
//! and `L0` foundation (`i18n`, `theme`, `ui_kit`).

pub(crate) mod view;

use pica_workspace::ResolvedBookmark;
use rune::Icon;

/// 16×16 crisp outline bookmark icon.
pub(crate) static ICON_BOOKMARK: Icon = Icon {
    name: "pica-bookmark-outline",
    view: 16.0,
    body: r#"<path d="M4 2.5h8a1 1 0 0 1 1 1v10.75a.25.25 0 0 1-.4.2L8 11.15l-4.6 3.3a.25.25 0 0 1-.4-.2V3.5a1 1 0 0 1 1-1Z" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linejoin="round"/>"#,
};

/// 16×16 solid filled bookmark icon (used when the current line is bookmarked).
pub(crate) static ICON_BOOKMARK_FILLED: Icon = Icon {
    name: "pica-bookmark-filled",
    view: 16.0,
    body: r#"<path d="M4 2.5h8a1 1 0 0 1 1 1v10.75a.25.25 0 0 1-.4.2L8 11.15l-4.6 3.3a.25.25 0 0 1-.4-.2V3.5a1 1 0 0 1 1-1Z" fill="currentColor"/>"#,
};

/// Element key of the anchored Bookmarks popover card.
pub(crate) const BOOKMARKS_POPOVER_KEY: &str = "bookmarks-popover";

/// Element key of the Outline inspector top Bookmarks strip.
pub(crate) const OUTLINE_BOOKMARKS_STRIP_KEY: &str = "outline-bookmarks-strip";

/// Transient state of the anchored Document Location Bookmarks popover.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BookmarksPopoverState {
    /// Element key of the trigger button anchoring the popover.
    pub(crate) anchor_key: String,
    /// Highlighted row index for keyboard navigation.
    pub(crate) selected: usize,
}

/// Action emitted by the Bookmarks popover or Outline bookmarks strip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum BookmarkUiAction {
    /// Jump to the bookmark with the given ID (pushing history + unfolding enclosures).
    Jump { id: String, line: usize },
    /// Toggle a bookmark on the active document's current caret line.
    ToggleCurrentLine,
    /// Remove one bookmark by ID.
    Remove(String),
    /// Clear all bookmarks in the active document.
    ClearAll,
    /// Dismiss the bookmarks popover.
    Dismiss,
}

/// Computes the next or previous bookmark relative to 1-based `current_line`
/// with wrap-around so single-bookmark jump-back works in 1 keystroke.
#[must_use]
pub(crate) fn step_bookmark_target(
    bookmarks: &[ResolvedBookmark],
    current_line: usize,
    forward: bool,
) -> Option<&ResolvedBookmark> {
    if bookmarks.is_empty() {
        return None;
    }
    if bookmarks.len() == 1 {
        return Some(&bookmarks[0]);
    }
    if forward {
        bookmarks
            .iter()
            .find(|b| b.line > current_line)
            .or_else(|| bookmarks.first())
    } else {
        bookmarks
            .iter()
            .rev()
            .find(|b| b.line < current_line)
            .or_else(|| bookmarks.last())
    }
}

/// Computes a compact deterministic signature for resolved bookmarks.
#[must_use]
pub(crate) fn bookmarks_signature(bookmarks: &[ResolvedBookmark]) -> u64 {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash as _, Hasher as _};
    let mut h = DefaultHasher::new();
    bookmarks.len().hash(&mut h);
    for b in bookmarks {
        (&b.record.id, b.line, b.byte_offset, &b.record.label).hash(&mut h);
    }
    h.finish()
}
