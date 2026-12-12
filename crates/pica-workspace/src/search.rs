//! Cross-file search (docs §2.2).
//!
//! Matching is delegated to [`FindState`], so the product has a single matcher.
//! Open documents are searched from memory, so unsaved edits are found and stale
//! disk content is not. [`crate::WorkspaceSnapshot`] owns the off-thread scan.

use std::collections::BTreeMap;
use std::ops::Range;

use pica_buffer::{BufferMetadata, BufferOffset, Revision};
use pica_editor::{FindOptions, FindState, LineMatch};

use crate::error::WorkspaceError;
use crate::path::WorkspacePath;
use crate::scan::ScanProgress;
use crate::session::{DocumentId, WorkspaceSession};
use crate::snapshot::{SnapshotSource, WorkspaceSnapshot};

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

/// A shared flag that stops a running workspace search.
pub type SearchCancel = crate::ScanCancel;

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
        self.search_with_progress(query, cancel, |_| {})
    }

    /// Searches the snapshot and reports directory discovery and files checked.
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError::Search`] for an invalid pattern.
    pub fn search_with_progress(
        &self,
        query: &SearchQuery,
        cancel: &SearchCancel,
        progress: impl FnMut(ScanProgress),
    ) -> Result<SearchResults, WorkspaceError> {
        run(self, query, cancel, progress)
    }
}

pub(crate) fn search_snapshot(
    snapshot: &WorkspaceSnapshot,
    query: &SearchQuery,
) -> Result<SearchResults, WorkspaceError> {
    snapshot.search_cancellable(query, &SearchCancel::new())
}

fn run(
    snapshot: &WorkspaceSnapshot,
    query: &SearchQuery,
    cancel: &SearchCancel,
    progress: impl FnMut(ScanProgress),
) -> Result<SearchResults, WorkspaceError> {
    // Compile the query before any directory traversal or disk read.
    let mut finder = FindState::new();
    finder
        .set_query(&query.pattern, query.options)
        .map_err(|error| WorkspaceError::Search(error.to_string()))?;

    let job = finder.job();
    let mut results = SearchResults::default();
    results.skipped = snapshot.scan_sources(cancel, progress, |path, source| {
        let mut push = |hit: LineMatch<'_>, revision| {
            if results.hits.len() >= query.limit {
                results.truncated = true;
                return false;
            }
            results
                .hits
                .push(SearchHit::from_match(path, revision, hit));
            true
        };
        let cancelled = || cancel.is_cancelled();
        Some(match source {
            SnapshotSource::Open(doc) => {
                results.open_revisions.insert(doc.id, doc.revision);
                job.visit_line_matches(doc.text.chunks(), cancelled, |hit| {
                    push(hit, Some(doc.revision))
                })
            }
            SnapshotSource::Disk(bytes) => {
                let text = BufferMetadata::utf8_content(&bytes).ok()?;
                job.visit_line_matches([text], cancelled, |hit| push(hit, None))
            }
        })
    });
    results.cancelled = cancel.is_cancelled();
    Ok(results)
}

impl SearchHit {
    /// Creates the same preview for editor, workspace, and warm Agent searches.
    #[must_use]
    pub fn from_match(
        path: &WorkspacePath,
        revision: Option<Revision>,
        hit: LineMatch<'_>,
    ) -> Self {
        let matched = hit.local_range();
        let window = preview_window(hit.line(), matched.start);
        let start = matched.start - window.start;
        let end = matched.end.min(window.end) - window.start;
        Self {
            path: path.clone(),
            range: hit.range(),
            line: hit.row,
            preview: hit.line()[window.clone()].to_owned(),
            preview_start: window.start,
            preview_cut_end: window.end < hit.line().len(),
            preview_match: start..end,
            revision,
        }
    }
}

/// Walk only the context surrounding the match, even on a multi-megabyte line.
/// At the end of a row, backfill from the left to keep the full preview width.
fn preview_window(line: &str, at: usize) -> Range<usize> {
    if line.len() <= PREVIEW_CHARS {
        return 0..line.len();
    }
    let start = line[..at]
        .char_indices()
        .rev()
        .nth(PREVIEW_LEAD - 1)
        .map_or(0, |(offset, _)| offset);
    if let Some((len, _)) = line[start..].char_indices().nth(PREVIEW_CHARS) {
        return start..start + len;
    }
    let start = line
        .char_indices()
        .rev()
        .nth(PREVIEW_CHARS - 1)
        .map_or(0, |(offset, _)| offset);
    start..line.len()
}
