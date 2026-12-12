//! Workspace-wide search and the current document's outline for the Rune host.
//!
//! Both features are read-only projections. Search delegates matching to
//! [`pica_workspace::WorkspaceSnapshot::search_cancellable`], which searches
//! open documents from their unsaved `Rope` and everything else from disk.
//! The outline delegates heading extraction to
//! [`pica_workspace::WorkspaceIndex`], which itself calls
//! `pica_markdown::outline` on the shared CST. This module never parses
//! Markdown, never reads files itself and never owns document text.
//!
//! # Background tasks
//!
//! The module models work explicitly instead of spawning it:
//!
//! * [`WorkspaceSearch::begin`] captures an immutable snapshot, invalidates
//!   older results and returns an owned [`SearchTask`].
//! * [`Outline::begin`] does the same for one document's outline and returns
//!   an [`OutlineTask`].
//! * The host runs the task on its own executor and calls `run()` there.
//! * The host publishes the result with [`WorkspaceSearch::publish`] or
//!   [`Outline::publish`], supplying the live open-document revisions.
//!   Publication rejects results captured at an older revision, so a stale
//!   hit's byte offsets are never applied to newer text.
//!
//! The views are native Rune elements. They only call back into the host:
//! [`search_view`] and [`outline_view_with_math`] report an [`OpenRequest`] (workspace
//! path plus optional [`BufferOffset`] range), and the host decides how to
//! open the path, move the caret and report errors.
//!
//! # UTF-8
//!
//! Every offset here is a UTF-8 byte offset from `pica-buffer`. Search preview
//! match ranges are clamped to character boundaries before they reach a Rune
//! span, and outline targets come from the shared CST's `title_range`.

mod outline;
mod search;
mod view_outline;
mod view_search;

use std::ops::Range;

use pica_buffer::BufferOffset;
use pica_workspace::WorkspacePath;

/// Root key of the search panel.
pub const SEARCH_KEY: &str = "workspace-search";
/// Key of the native single-line query field.
pub const SEARCH_FIELD_KEY: &str = "workspace-search-field";
/// Key of the scrollable result list.
pub const SEARCH_RESULTS_KEY: &str = "workspace-search-results";
/// Key of the summary line.
pub const SEARCH_STATUS_KEY: &str = "workspace-search-status";
/// Key of the initial guidance shown before any query.
pub const SEARCH_IDLE_KEY: &str = "workspace-search-idle";
/// Key of the guidance shown when a query has no matches.
pub const SEARCH_EMPTY_KEY: &str = "workspace-search-no-results";
/// Key of the case-sensitive toggle button in workspace search.
pub const SEARCH_CASE_KEY: &str = "workspace-search-case";
/// Key of the whole-word toggle button in workspace search.
pub const SEARCH_WORD_KEY: &str = "workspace-search-word";
/// Key of the regex toggle button in workspace search.
pub const SEARCH_REGEX_KEY: &str = "workspace-search-regex";

/// Root key of the outline panel.
pub const OUTLINE_KEY: &str = "document-outline";
/// Key of the scrollable heading list.
pub const OUTLINE_LIST_KEY: &str = "document-outline-list";
/// Key of the "no document open" guidance.
pub const OUTLINE_NO_DOCUMENT_KEY: &str = "document-outline-no-document";
/// Key of the "document has no headings" guidance.
pub const OUTLINE_EMPTY_KEY: &str = "document-outline-empty";
/// Key of the guidance shown while headings are read.
pub const OUTLINE_LOADING_KEY: &str = "document-outline-loading";
/// Key of the outline's progress or error line.
pub const OUTLINE_STATUS_KEY: &str = "document-outline-status";
/// Key of the button that asks the host to rebuild the outline.
pub const OUTLINE_REFRESH_KEY: &str = "document-outline-refresh";
/// Key of the outline's heading count.
pub const OUTLINE_COUNT_KEY: &str = "document-outline-count";

/// Default maximum number of search hits.
pub const DEFAULT_SEARCH_LIMIT: usize = 500;

/// Display text for a heading whose title has no visible characters.
pub const UNTITLED_HEADING: &str = "(untitled heading)";

/// A stable element key for a search hit.
#[must_use]
pub fn search_hit_key(path: &WorkspacePath, range: &Range<BufferOffset>) -> String {
    format!("search-hit-{}-{}", path.as_str(), range.start.get())
}

/// A stable element key for a result file heading.
#[must_use]
pub fn search_file_key(path: &WorkspacePath) -> String {
    format!("search-file-{}", path.as_str())
}

/// A stable element key for one outline row.
#[must_use]
pub fn outline_entry_key(index: usize) -> String {
    format!("outline-entry-{index}")
}

#[allow(unused_imports)]
pub use self::outline::{
    Outline, OutlineDocument, OutlineEntry, OutlinePhase, OutlinePublish, OutlineRun, OutlineTask,
};
#[allow(unused_imports)]
pub use self::search::{
    OpenRequest, Preview, SearchPhase, SearchPublish, SearchRow, SearchRun, SearchTask,
    WorkspaceSearch, group_search_results,
};
#[allow(unused_imports)]
pub use self::view_outline::{OutlineMathContext, outline_view_with_palette_dynamic};
#[cfg(test)]
#[allow(unused_imports)]
pub use self::view_outline::{outline_view, outline_view_with_math};
#[cfg(test)]
#[allow(unused_imports)]
pub use self::view_search::search_view;
#[allow(unused_imports)]
pub use self::view_search::{SearchPalette, search_view_with_palette};

#[cfg(test)]
#[allow(unused_imports)]
use {
    pica_buffer::Revision,
    pica_editor::FindOptions,
    pica_workspace::{
        DocumentId, SearchCancel, SearchHit, SearchQuery, SearchResults, WorkspaceError,
        WorkspaceSnapshot,
    },
    rune::{
        Color, Cursor, El, InputMode, ScrollSpec, Span, TextEdit, TextStyle, Tx, col, el, row,
        text, text_input,
    },
    std::collections::BTreeMap,
    std::fmt,
    std::rc::Rc,
};

#[cfg(test)]
#[path = "../workspace_search_tests.rs"]
mod tests;
