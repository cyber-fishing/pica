use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;

mod display;
use display::DisplayRows;
pub(super) use display::Item;

use pica_buffer::{BufferOffset, Revision};
use pica_editor::FindOptions;
use pica_workspace::{
    DocumentId, SearchCancel, SearchHit, SearchQuery, SearchResults, WorkspaceError, WorkspacePath,
    WorkspaceSnapshot,
};
use rune::TextEdit;

use super::DEFAULT_SEARCH_LIMIT;

/// A host request to open one workspace document at an optional byte range.
///
/// `range` is `Some` for a search hit (the match) and for an outline entry
/// (an empty range at the heading title start, so the host places the caret
/// without selecting the heading). It is `None` when a result file heading is
/// activated and no particular offset is meant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenRequest {
    /// The normalized workspace-relative Markdown path.
    pub path: WorkspacePath,
    /// UTF-8 byte range to reveal or select, valid at the revision that
    /// produced the request.
    pub range: Option<Range<BufferOffset>>,
}

impl OpenRequest {
    /// Builds a request for `path`.
    #[must_use]
    pub fn new(path: WorkspacePath, range: Option<Range<BufferOffset>>) -> Self {
        Self { path, range }
    }
}

/// The lifecycle of one search.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SearchPhase {
    /// No query has been run yet, or the results were cleared.
    Idle,
    /// A task was started; its result has not been published.
    Searching,
    /// The last search completed.
    Ready {
        /// Number of hits.
        hits: usize,
        /// Number of distinct files.
        files: usize,
    },
    /// The last scan was stopped before it completed.
    Cancelled,
    /// The query could not be compiled or the scan failed.
    Failed(String),
}

/// One line of the grouped search results.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SearchRow {
    /// A file heading with its hit count.
    File {
        /// The file.
        path: WorkspacePath,
        /// How many hits the file has.
        count: usize,
    },
    /// One match.
    Hit {
        /// The file.
        path: WorkspacePath,
        /// Byte range of the match in the file text.
        range: Range<BufferOffset>,
        /// Zero-based row of the match.
        line: u32,
        /// The matching line, cut around the match.
        preview: Preview,
    },
}

impl SearchRow {
    /// The file this row belongs to.
    #[cfg(test)]
    #[must_use]
    pub fn path(&self) -> &WorkspacePath {
        match self {
            Self::File { path, .. } | Self::Hit { path, .. } => path,
        }
    }
}

/// A matching line cut to at most 200 characters around the match.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preview {
    /// The visible line text.
    pub text: String,
    /// Byte range of the match inside [`Self::text`], always on character
    /// boundaries.
    pub match_range: Range<usize>,
    /// Whether text was cut from before the preview.
    pub cut_start: bool,
    /// Whether the line continues after the preview.
    pub cut_end: bool,
}

/// What happened when a search result was published.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchPublish {
    /// The result belongs to the current generation and revision and is now
    /// visible.
    Applied,
    /// The result is older than the current generation, or an open document
    /// moved since the snapshot; discard it and, for a moved revision,
    /// schedule the search again.
    Stale,
    /// The scan or its query was cancelled; no partial result is shown.
    Cancelled,
    /// The query was invalid or the scan failed.
    Failed,
}

/// The query, results and editing state of one workspace search panel.
///
/// The query is a chrome [`TextEdit`]; it is never document text. The search
/// input is an immutable [`WorkspaceSnapshot`] captured by [`Self::begin`].
pub struct WorkspaceSearch {
    pub(super) query: TextEdit,
    options: FindOptions,
    limit: usize,
    phase: SearchPhase,
    pub(super) display: Arc<DisplayRows>,
    compared_selection: bool,
    pub(super) selected_hit: Option<usize>,
    expanded: std::collections::BTreeSet<WorkspacePath>,
    truncated: bool,
    skipped: Vec<WorkspacePath>,
    open_revisions: BTreeMap<DocumentId, Revision>,
    generation: u64,
    cancel: Option<SearchCancel>,
}

impl Default for WorkspaceSearch {
    fn default() -> Self {
        Self::new()
    }
}

impl WorkspaceSearch {
    /// Creates an empty search with literal, case-insensitive matching.
    #[must_use]
    pub fn new() -> Self {
        Self {
            query: TextEdit::default(),
            options: FindOptions::default(),
            limit: DEFAULT_SEARCH_LIMIT,
            phase: SearchPhase::Idle,
            display: Arc::default(),
            compared_selection: false,
            selected_hit: None,
            expanded: Default::default(),
            truncated: false,
            skipped: Vec::new(),
            open_revisions: BTreeMap::new(),
            generation: 0,
            cancel: None,
        }
    }

    /// The native short-text model to bind to Rune's `text_input`.
    pub fn query_edit(&mut self) -> &mut TextEdit {
        &mut self.query
    }

    /// The current query text.
    #[must_use]
    pub fn query(&self) -> &str {
        &self.query.text
    }

    /// Sets the query programmatically. A host must call [`Self::begin`] to
    /// search it.
    pub fn set_query(&mut self, query: impl Into<String>) {
        self.query = TextEdit::new(query.into());
    }

    /// How the query is matched.
    #[must_use]
    pub fn options(&self) -> FindOptions {
        self.options
    }

    /// Replaces the matching options for the next [`Self::begin`].
    pub fn set_options(&mut self, options: FindOptions) {
        self.options = options;
    }

    /// Toggles case-sensitive matching.
    pub fn toggle_case_sensitive(&mut self) -> bool {
        self.options.case_sensitive = !self.options.case_sensitive;
        self.options.case_sensitive
    }

    /// Toggles whole-word matching.
    pub fn toggle_whole_word(&mut self) -> bool {
        self.options.whole_word = !self.options.whole_word;
        self.options.whole_word
    }

    /// Toggles regular-expression matching.
    pub fn toggle_regex(&mut self) -> bool {
        self.options.regex = !self.options.regex;
        self.options.regex
    }

    /// The maximum number of hits.
    #[cfg(test)]
    #[must_use]
    pub fn limit(&self) -> usize {
        self.limit
    }

    /// Replaces the hit limit for the next [`Self::begin`].
    #[cfg(test)]
    pub fn set_limit(&mut self, limit: usize) {
        self.limit = limit;
    }

    /// The lifecycle of the last search.
    #[must_use]
    pub fn phase(&self) -> &SearchPhase {
        &self.phase
    }

    /// The grouped rows of the last applied result.
    #[must_use]
    pub fn rows(&self) -> &[SearchRow] {
        &self.display.rows
    }

    pub(super) fn toggle_group(&mut self, path: &WorkspacePath) {
        self.selected_hit = None;
        if !self.expanded.remove(path) {
            self.expanded.insert(path.clone());
        }
        self.display = Arc::new(DisplayRows::new(
            Arc::clone(&self.display.rows),
            &self.expanded,
            self.display.version.wrapping_add(1),
        ));
    }

    /// Whether the hit limit cut the last result short.
    #[must_use]
    pub fn truncated(&self) -> bool {
        self.truncated
    }

    /// Files the last scan could not read as UTF-8.
    #[must_use]
    pub fn skipped(&self) -> &[WorkspacePath] {
        &self.skipped
    }

    /// Open-document revisions scanned into the last applied result.
    #[cfg(test)]
    #[must_use]
    pub fn open_revisions(&self) -> &BTreeMap<DocumentId, Revision> {
        &self.open_revisions
    }

    pub(super) fn step_hit(&mut self, down: bool) -> Option<String> {
        let hits = &self.display.hits;
        if hits.is_empty() {
            return None;
        }
        let pos = self
            .selected_hit
            .and_then(|i| hits.binary_search_by_key(&i, |&(source, _)| source).ok());
        let next = match (pos, down) {
            (Some(i), true) => (i + 1) % hits.len(),
            (Some(i), false) => (i + hits.len() - 1) % hits.len(),
            (None, true) => 0,
            (None, false) => hits.len() - 1,
        };
        let (source, item) = hits[next];
        self.selected_hit = Some(source);
        self.compared_selection = false;
        Some(self.display.items[item].key())
    }

    /// Keep the keyboard highlight for return, but only honor an explicit
    /// pick once when cycling through the companion pane.
    pub(crate) fn did_compare(&mut self) {
        self.compared_selection = true;
    }

    pub(crate) fn selected_request(&self) -> Option<OpenRequest> {
        if let Some(SearchRow::Hit { path, range, .. }) =
            self.selected_hit.and_then(|i| self.rows().get(i))
        {
            Some(OpenRequest::new(path.clone(), Some(range.clone())))
        } else {
            self.first_open_request()
        }
    }

    pub(crate) const fn search_generation(&self) -> u64 {
        self.generation
    }

    pub(crate) fn comparison_request(
        &self,
        source: Option<&WorkspacePath>,
        peer: Option<(&WorkspacePath, Range<BufferOffset>)>,
    ) -> Option<OpenRequest> {
        if self.selected_hit.is_some()
            && (peer.is_none() || !self.compared_selection)
            && let Some(request) = self.selected_request()
            && !peer.as_ref().is_some_and(|(path, range)| {
                *path == &request.path && Some(range) == request.range.as_ref()
            })
        {
            return Some(request);
        }
        // Cycle through other sources in result order. Repeatedly choosing
        // the first match would bounce back to the pinned original.
        let current = peer.as_ref().map(|(path, _)| *path);
        let mut first = None;
        let mut after = current.is_none();
        for row in self.rows() {
            let SearchRow::Hit { path, range, .. } = row else {
                continue;
            };
            if Some(path) == current {
                after = true;
            } else if Some(path) != source {
                if after {
                    return Some(OpenRequest::new(path.clone(), Some(range.clone())));
                }
                first.get_or_insert((path, range));
            }
        }
        first
            .map(|(path, range)| OpenRequest::new(path.clone(), Some(range.clone())))
            .or_else(|| {
                if peer.is_none() {
                    self.first_open_request()
                } else {
                    None
                }
            })
    }

    /// First hit when there is no keyboard selection.
    #[must_use]
    pub fn first_open_request(&self) -> Option<OpenRequest> {
        self.rows().iter().find_map(|row| match row {
            SearchRow::Hit { path, range, .. } => {
                Some(OpenRequest::new(path.clone(), Some(range.clone())))
            }
            SearchRow::File { .. } => None,
        })
    }

    /// Starts a new search over `snapshot` and returns the task to run.
    ///
    /// A blank query clears the panel and returns `None`. Starting a search
    /// cancels the previous task and discards its result on arrival.
    pub fn begin(&mut self, snapshot: WorkspaceSnapshot) -> Option<SearchTask> {
        self.generation = self.generation.wrapping_add(1);
        if let Some(cancel) = self.cancel.take() {
            cancel.cancel();
        }
        self.display = Arc::default();
        self.compared_selection = false;
        self.selected_hit = None;
        self.expanded.clear();
        self.truncated = false;
        self.skipped.clear();
        self.open_revisions.clear();
        if self.query.text.trim().is_empty() {
            self.phase = SearchPhase::Idle;
            return None;
        }
        let cancel = SearchCancel::new();
        self.cancel = Some(cancel.clone());
        self.phase = SearchPhase::Searching;
        Some(SearchTask {
            generation: self.generation,
            snapshot,
            query: SearchQuery {
                pattern: self.query.text.clone(),
                options: self.options,
                limit: self.limit,
            },
            cancel,
        })
    }

    /// Cancels the active scan and clears the visible result.
    pub fn clear(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        if let Some(cancel) = self.cancel.take() {
            cancel.cancel();
        }
        self.phase = SearchPhase::Idle;
        self.display = Arc::default();
        self.compared_selection = false;
        self.selected_hit = None;
        self.expanded.clear();
        self.truncated = false;
        self.skipped.clear();
        self.open_revisions.clear();
    }

    /// Publishes one worker result.
    ///
    /// `current_revision` must return the live revision of an open document,
    /// or `None` once it is closed. Neither an older generation nor a result
    /// whose open documents moved may be shown: their byte offsets describe
    /// text that is no longer current.
    pub fn publish(
        &mut self,
        run: SearchRun,
        current_revision: impl Fn(DocumentId) -> Option<Revision>,
    ) -> SearchPublish {
        if run.generation != self.generation {
            return SearchPublish::Stale;
        }
        self.cancel = None;
        let results = match run.result {
            Ok(results) => results,
            Err(WorkspaceError::Cancelled) => {
                self.phase = SearchPhase::Cancelled;
                return SearchPublish::Cancelled;
            }
            Err(error) => {
                self.phase = SearchPhase::Failed(error.to_string());
                return SearchPublish::Failed;
            }
        };
        if results.cancelled {
            self.phase = SearchPhase::Cancelled;
            return SearchPublish::Cancelled;
        }
        let stale = results
            .open_revisions
            .iter()
            .any(|(id, revision)| current_revision(*id) != Some(*revision));
        if stale {
            self.phase = SearchPhase::Searching;
            return SearchPublish::Stale;
        }
        self.display = Arc::new(DisplayRows::new(
            Arc::new(group_search_results(&results)),
            &self.expanded,
            self.generation,
        ));
        self.truncated = results.truncated;
        self.skipped = results.skipped;
        self.open_revisions = results.open_revisions;
        let files = self
            .rows()
            .iter()
            .filter(|row| matches!(row, SearchRow::File { .. }))
            .count();
        self.phase = SearchPhase::Ready {
            hits: results.hits.len(),
            files,
        };
        SearchPublish::Applied
    }
}

/// An owned search over one immutable workspace snapshot.
///
/// [`WorkspaceSnapshot`] is `Send` and capturing it does no disk work, so the
/// host may move this task to a background executor. The host owns scheduling
/// and publication; this type only describes the job.
pub struct SearchTask {
    generation: u64,
    snapshot: WorkspaceSnapshot,
    query: SearchQuery,
    cancel: SearchCancel,
}

impl SearchTask {
    /// The generation this task belongs to.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The query the task runs.
    #[cfg(test)]
    #[must_use]
    pub fn query(&self) -> &SearchQuery {
        &self.query
    }

    /// Requests that the scan stop at its next safe boundary.
    #[cfg(test)]
    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    /// Whether a stop was requested.
    #[cfg(test)]
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }

    /// Runs the search on the calling thread.
    ///
    /// Open documents are matched from the snapshot's in-memory revisions, so
    /// unsaved edits are found and stale disk text is not.
    #[must_use]
    pub fn run(&self) -> SearchRun {
        SearchRun {
            generation: self.generation,
            result: self.snapshot.search_cancellable(&self.query, &self.cancel),
        }
    }
}

/// The result of one [`SearchTask::run`].
pub struct SearchRun {
    /// Generation shared with the originating [`WorkspaceSearch`].
    pub generation: u64,
    /// The scan outcome.
    pub result: Result<SearchResults, WorkspaceError>,
}

/// Groups hits, already in path order, under one heading per file.
#[must_use]
pub fn group_search_results(results: &SearchResults) -> Vec<SearchRow> {
    let mut rows: Vec<SearchRow> = Vec::new();
    let mut heading: Option<usize> = None;
    for hit in &results.hits {
        let same_file = matches!(
            heading.and_then(|index| rows.get(index)),
            Some(SearchRow::File { path, .. }) if *path == hit.path
        );
        if !same_file {
            heading = Some(rows.len());
            rows.push(SearchRow::File {
                path: hit.path.clone(),
                count: 0,
            });
        }
        if let Some(SearchRow::File { count, .. }) = heading.and_then(|index| rows.get_mut(index)) {
            *count += 1;
        }
        rows.push(SearchRow::Hit {
            path: hit.path.clone(),
            range: hit.range.clone(),
            line: hit.line,
            preview: preview_of(hit),
        });
    }
    rows
}

fn preview_of(hit: &SearchHit) -> Preview {
    let mut start = hit.preview_match.start.min(hit.preview.len());
    let mut end = hit.preview_match.end.min(hit.preview.len());
    while start > 0 && !hit.preview.is_char_boundary(start) {
        start -= 1;
    }
    while end < hit.preview.len() && !hit.preview.is_char_boundary(end) {
        end += 1;
    }
    if end < start {
        end = start;
    }
    Preview {
        text: hit.preview.clone(),
        match_range: start..end,
        cut_start: hit.preview_start > 0,
        cut_end: hit.preview_cut_end,
    }
}
