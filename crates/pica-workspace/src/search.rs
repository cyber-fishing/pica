//! Cross-file search (docs §2.2).
//!
//! Matching is delegated to [`FindState`], so the product has a single matcher.
//! Open documents are searched from memory, so unsaved edits are found and stale
//! disk content is not. [`crate::WorkspaceSnapshot`] owns the off-thread scan.

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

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

/// A shared flag that stops a running search at the next document or match.
///
/// Cloning shares the flag, so the owner keeps one clone to cancel while the
/// background scan polls the other.
#[derive(Clone, Debug, Default)]
pub struct SearchCancel(Arc<AtomicBool>);

impl SearchCancel {
    /// A fresh, not yet cancelled flag.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Asks every scan holding this flag to stop.
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    /// Whether [`SearchCancel::cancel`] was called.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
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
    /// Byte offset of `preview` within its row, so a UI can tell that text was
    /// cut before the preview.
    pub preview_start: usize,
    /// Whether the row continues after the end of `preview`.
    pub preview_cut_end: bool,
    /// Byte range of the match inside `preview`.
    pub preview_match: Range<usize>,
    /// The revision of the open document the hit was found in; `None` for a
    /// file read from disk. Offsets are only valid at that revision.
    pub revision: Option<Revision>,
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
    /// Whether a [`SearchCancel`] stopped the scan early; the hits found so
    /// far are then incomplete and must not be shown as the answer.
    pub cancelled: bool,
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

impl WorkspaceSnapshot {
    /// Like [`WorkspaceSnapshot::search`], but stops between documents and
    /// between matches once `cancel` is set, returning the partial result with
    /// [`SearchResults::cancelled`] set.
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError::Search`] for an invalid pattern.
    pub fn search_cancellable(
        &self,
        query: &SearchQuery,
        cancel: &SearchCancel,
    ) -> Result<SearchResults, WorkspaceError> {
        run(self, query, Some(cancel))
    }
}

pub(crate) fn search_snapshot(
    snapshot: &WorkspaceSnapshot,
    query: &SearchQuery,
) -> Result<SearchResults, WorkspaceError> {
    run(snapshot, query, None)
}

fn run(
    snapshot: &WorkspaceSnapshot,
    query: &SearchQuery,
    cancel: Option<&SearchCancel>,
) -> Result<SearchResults, WorkspaceError> {
    let is_cancelled = || cancel.is_some_and(SearchCancel::is_cancelled);
    // Compile the query before any directory traversal or disk read.
    let mut finder = FindState::new();
    finder
        .set_query(&query.pattern, query.options)
        .map_err(|error| WorkspaceError::Search(error.to_string()))?;

    let mut results = SearchResults::default();
    let mut cancelled = false;
    results.skipped = snapshot.scan(|document| {
        if is_cancelled() {
            cancelled = true;
            return false;
        }
        if let (Some(id), Some(revision)) = (document.id, document.revision) {
            results.open_revisions.insert(id, revision);
        }
        finder.search(&document.text, document.revision.unwrap_or_default());
        for range in finder.matches() {
            if results.hits.len() >= query.limit {
                results.truncated = true;
                return false;
            }
            if is_cancelled() {
                cancelled = true;
                return false;
            }
            results.hits.push(make_hit(
                &document.path,
                &document.text,
                document.revision,
                range,
            ));
        }
        true
    });
    results.cancelled = cancelled;
    Ok(results)
}

/// Builds the hit for one match.
fn make_hit(
    path: &WorkspacePath,
    text: &Rope,
    revision: Option<Revision>,
    range: &Range<BufferOffset>,
) -> SearchHit {
    let line = text.offset_to_point(range.start).row;
    let preview = text.line_range(line).map_or_else(Preview::default, |row| {
        let start = range.start.bytes_since(row.start);
        let end = range.end.bytes_since(row.start);
        Preview::cut(&text.slice(row), start..end)
    });
    SearchHit {
        path: path.clone(),
        range: range.clone(),
        line,
        preview: preview.text,
        preview_start: preview.start,
        preview_cut_end: preview.cut_end,
        preview_match: preview.matched,
        revision,
    }
}

/// A row cut to at most [`PREVIEW_CHARS`] characters around a match.
#[derive(Default)]
struct Preview {
    text: String,
    start: usize,
    cut_end: bool,
    matched: Range<usize>,
}

impl Preview {
    /// Cuts `line` around `matched`, the byte range of the match in `line`
    /// (matches never span rows, so it lies inside the line).
    fn cut(line: &str, matched: Range<usize>) -> Self {
        let total = line.chars().count();
        let (start, end) = if total <= PREVIEW_CHARS {
            (0, line.len())
        } else {
            let match_char = line
                .get(..matched.start)
                .map_or(0, |before| before.chars().count());
            let first = match_char
                .saturating_sub(PREVIEW_LEAD)
                .min(total.saturating_sub(PREVIEW_CHARS));
            let byte_of = |char_index: usize| {
                line.char_indices()
                    .nth(char_index)
                    .map_or(line.len(), |(byte, _)| byte)
            };
            (byte_of(first), byte_of(first + PREVIEW_CHARS))
        };
        let from = matched.start.clamp(start, end) - start;
        let to = matched.end.clamp(start, end) - start;
        Self {
            text: line.get(start..end).unwrap_or_default().to_owned(),
            start,
            cut_end: end < line.len(),
            matched: from..to,
        }
    }
}
