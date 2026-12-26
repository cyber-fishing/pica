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
    mut progress: impl FnMut(ScanProgress),
) -> Result<SearchResults, WorkspaceError> {
    use std::collections::HashSet;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::registry::file_id;
    use crate::{sandbox, tree};

    // Compile the query before any directory traversal or disk read.
    let mut validator = FindState::new();
    validator
        .set_query(&query.pattern, query.options)
        .map_err(|error| WorkspaceError::Search(error.to_string()))?;

    let mut results = SearchResults::default();
    if cancel.is_cancelled() {
        results.cancelled = true;
        return Ok(results);
    }

    progress(ScanProgress::Discovering);
    let paths = tree::markdown_files_cancellable(&snapshot.root, &snapshot.config, cancel);
    if cancel.is_cancelled() {
        results.cancelled = true;
        return Ok(results);
    }

    let mut work: Vec<(
        usize,
        WorkspacePath,
        PathBuf,
        Option<crate::registry::FileId>,
    )> = Vec::with_capacity(paths.len());
    let mut skipped_early: Vec<(usize, WorkspacePath)> = Vec::new();
    let mut seen_paths = HashSet::with_capacity(paths.len());
    let mut seen_ids = HashSet::with_capacity(paths.len());
    for (index, path) in paths.into_iter().enumerate() {
        if cancel.is_cancelled() {
            results.cancelled = true;
            return Ok(results);
        }
        let shown = PathBuf::from(path.as_str());
        let Ok(real) = sandbox::check_real(&snapshot.root, &path, &shown) else {
            skipped_early.push((index, path));
            continue;
        };
        let Ok(file_metadata) = std::fs::metadata(&real) else {
            skipped_early.push((index, path));
            continue;
        };
        let identity = file_id(&file_metadata);
        if !seen_paths.insert(real.clone()) || identity.is_some_and(|id| !seen_ids.insert(id)) {
            continue;
        }
        work.push((index, path, real, identity));
    }

    let total = work.len() + skipped_early.len();
    let done_counter = AtomicUsize::new(skipped_early.len());
    progress(ScanProgress::Files {
        done: skipped_early.len(),
        total,
    });

    if query.limit == 0 || work.is_empty() {
        results.skipped = skipped_early.into_iter().map(|(_, p)| p).collect();
        if !cancel.is_cancelled() {
            progress(ScanProgress::Files { done: total, total });
        }
        results.cancelled = cancel.is_cancelled();
        return Ok(results);
    }

    enum ItemOutcome {
        Hits {
            hits: Vec<SearchHit>,
            open_rev: Option<(DocumentId, Revision)>,
            capped: bool,
        },
        Skipped(WorkspacePath),
    }

    let workers = if work.len() <= 8 {
        1
    } else {
        std::thread::available_parallelism()
            .map_or(4, std::num::NonZeroUsize::get)
            .clamp(1, 8)
            .min(work.len())
    };

    let search_one = |finder: &FindState,
                      path: &WorkspacePath,
                      real: &std::path::Path,
                      identity: Option<crate::registry::FileId>,
                      per_file_cap: usize|
     -> ItemOutcome {
        let job = finder.job();
        let cancelled = || cancel.is_cancelled();
        let mut hits = Vec::new();
        let mut open_rev = None;
        let mut capped = false;
        let mut push = |hit: LineMatch<'_>, revision| {
            if hits.len() >= per_file_cap {
                capped = true;
                return false;
            }
            hits.push(SearchHit::from_match(path, revision, hit));
            true
        };
        if let Some(open) = snapshot.find_open(real, identity) {
            open_rev = Some((open.id, open.revision));
            let _ = job.visit_line_matches(open.text.chunks(), cancelled, |hit| {
                push(hit, Some(open.revision))
            });
            return ItemOutcome::Hits {
                hits,
                open_rev,
                capped,
            };
        }
        let Some(bytes) = crate::snapshot::read_file(real, cancel) else {
            return ItemOutcome::Skipped(path.clone());
        };
        let Ok(text) = BufferMetadata::utf8_content(&bytes) else {
            return ItemOutcome::Skipped(path.clone());
        };
        let _ = job.visit_line_matches([text], cancelled, |hit| push(hit, None));
        ItemOutcome::Hits {
            hits,
            open_rev,
            capped,
        }
    };

    let mut outcomes: Vec<(usize, ItemOutcome)> = Vec::with_capacity(work.len());
    if workers <= 1 {
        let mut remaining = query.limit;
        for (index, path, real, identity) in &work {
            if cancel.is_cancelled() || remaining == 0 {
                break;
            }
            let outcome = search_one(&validator, path, real, *identity, remaining);
            let done = done_counter.fetch_add(1, Ordering::Relaxed) + 1;
            progress(ScanProgress::Files { done, total });
            let stop = match &outcome {
                ItemOutcome::Hits { hits, capped, .. } => {
                    remaining = remaining.saturating_sub(hits.len());
                    *capped || remaining == 0
                }
                ItemOutcome::Skipped(_) => false,
            };
            outcomes.push((*index, outcome));
            if stop {
                results.truncated = matches!(
                    outcomes.last(),
                    Some((_, ItemOutcome::Hits { capped: true, .. }))
                );
                break;
            }
        }
    } else {
        let next_idx = AtomicUsize::new(0);
        let buckets: Vec<Vec<(usize, ItemOutcome)>> = std::thread::scope(|scope| {
            let mut handles = Vec::with_capacity(workers);
            for _ in 0..workers {
                let next_idx = &next_idx;
                let work = &work;
                let pattern = query.pattern.as_str();
                let options = query.options;
                handles.push(scope.spawn(move || {
                    let mut finder = FindState::new();
                    let _ = finder.set_query(pattern, options);
                    let mut local = Vec::new();
                    loop {
                        if cancel.is_cancelled() {
                            break;
                        }
                        let pos = next_idx.fetch_add(1, Ordering::Relaxed);
                        let Some((index, path, real, identity)) = work.get(pos) else {
                            break;
                        };
                        let outcome = search_one(&finder, path, real, *identity, query.limit);
                        local.push((*index, outcome));
                    }
                    local
                }));
            }
            handles.into_iter().filter_map(|h| h.join().ok()).collect()
        });
        for bucket in buckets {
            outcomes.extend(bucket);
        }
        outcomes.sort_unstable_by_key(|(idx, _)| *idx);
    }

    let mut skipped_all: Vec<(usize, WorkspacePath)> = skipped_early;
    for (index, outcome) in outcomes {
        match outcome {
            ItemOutcome::Skipped(path) => skipped_all.push((index, path)),
            ItemOutcome::Hits {
                hits,
                open_rev,
                capped,
            } => {
                if let Some((id, rev)) = open_rev {
                    results.open_revisions.insert(id, rev);
                }
                for hit in hits {
                    if results.hits.len() >= query.limit {
                        results.truncated = true;
                        break;
                    }
                    results.hits.push(hit);
                }
                if capped && results.hits.len() >= query.limit {
                    results.truncated = true;
                }
                if results.truncated {
                    break;
                }
            }
        }
    }
    skipped_all.sort_unstable_by_key(|(idx, _)| *idx);
    results.skipped = skipped_all.into_iter().map(|(_, p)| p).collect();
    if !cancel.is_cancelled() && !results.truncated {
        progress(ScanProgress::Files { done: total, total });
    }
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
