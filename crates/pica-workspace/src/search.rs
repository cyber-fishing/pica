//! Cross-file search (docs §2.2).
//!
//! Matching is delegated to [`FindState`], so the product has a single matcher.
//! Open documents are searched from memory, so unsaved edits are found and stale
//! disk content is not. [`crate::WorkspaceSnapshot`] owns the off-thread scan.

use std::collections::BTreeMap;
use std::ops::Range;

use pica_buffer::{BufferOffset, Revision, Rope, TextSource};
use pica_editor::{FindOptions, FindState};

use crate::error::WorkspaceError;
use crate::path::WorkspacePath;
use crate::session::{DocumentId, WorkspaceSession};
use crate::snapshot::WorkspaceSnapshot;

/// Longest preview, in characters.
const PREVIEW_CHARS: usize = 200;
/// How many characters of context a truncated preview keeps before the match.
const PREVIEW_LEAD: usize = 40;

/// A cross-file search request.
#[derive(Clone, Debug)]
pub struct SearchQuery {
    /// The text or regular expression to find.
    pub pattern: String,
    /// How to match.
    pub options: FindOptions,
    /// Maximum number of hits to return.
    pub limit: usize,
}

/// One match.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchHit {
    /// The file containing the match.
    pub path: WorkspacePath,
    /// Byte range of the match in the file's text.
    pub range: Range<BufferOffset>,
    /// Zero-based row of the match start.
    pub line: u32,
    /// The matching row without its line terminator, at most 200 characters,
    /// cut around the match when the row is longer.
    pub preview: String,
}

/// The outcome of a cross-file search.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchResults {
    /// Hits in path order, then document order.
    pub hits: Vec<SearchHit>,
    /// Whether more matches exist beyond `limit`.
    pub truncated: bool,
    /// Open-document revisions scanned into this result. Interactive callers
    /// compare these before publishing offsets captured in the background.
    pub open_revisions: BTreeMap<DocumentId, Revision>,
    /// Files that could not be read or are not valid UTF-8.
    pub skipped: Vec<WorkspacePath>,
}

impl WorkspaceSession {
    /// Searches every Markdown file synchronously. Interactive callers should
    /// capture [`WorkspaceSession::snapshot`] and run its `search` in the
    /// background; both paths use exactly the same visibility and matcher.
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError::Search`] for an invalid pattern.
    pub fn search(&self, query: &SearchQuery) -> Result<SearchResults, WorkspaceError> {
        self.snapshot().search(query)
    }
}

pub(crate) fn search_snapshot(
    snapshot: &WorkspaceSnapshot,
    query: &SearchQuery,
) -> Result<SearchResults, WorkspaceError> {
    // Compile the query before any directory traversal or disk read.
    let mut finder = FindState::new();
    finder
        .set_query(&query.pattern, query.options)
        .map_err(|error| WorkspaceError::Search(error.to_string()))?;

    let mut results = SearchResults::default();
    results.skipped = snapshot.scan(|document| {
        if let (Some(id), Some(revision)) = (document.id, document.revision) {
            results.open_revisions.insert(id, revision);
        }
        finder.search(&document.text, document.revision.unwrap_or_default());
        for range in finder.matches() {
            if results.hits.len() >= query.limit {
                results.truncated = true;
                return false;
            }
            results
                .hits
                .push(make_hit(&document.path, &document.text, range));
        }
        true
    });
    Ok(results)
}

/// Builds the hit for one match.
fn make_hit(path: &WorkspacePath, text: &Rope, range: &Range<BufferOffset>) -> SearchHit {
    let line = text.offset_to_point(range.start).row;
    let preview = text.line_range(line).map_or_else(String::new, |row| {
        let column = range.start.bytes_since(row.start);
        preview(&text.slice(row), column)
    });
    SearchHit {
        path: path.clone(),
        range: range.clone(),
        line,
        preview,
    }
}

/// Cuts `line` to at most [`PREVIEW_CHARS`] characters around the byte
/// `column` where the match starts.
fn preview(line: &str, column: usize) -> String {
    let total = line.chars().count();
    if total <= PREVIEW_CHARS {
        return line.to_owned();
    }
    let match_char = line
        .get(..column)
        .map_or(0, |before| before.chars().count());
    let start = match_char
        .saturating_sub(PREVIEW_LEAD)
        .min(total.saturating_sub(PREVIEW_CHARS));
    line.chars().skip(start).take(PREVIEW_CHARS).collect()
}
