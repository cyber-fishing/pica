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

use std::collections::BTreeMap;
use std::fmt;
use std::ops::Range;
use std::rc::Rc;

use pica_buffer::{BufferOffset, Revision};
use pica_editor::FindOptions;
use pica_workspace::{
    DocumentId, SearchCancel, SearchHit, SearchQuery, SearchResults, WorkspaceError, WorkspacePath,
    WorkspaceSnapshot,
};
use rune::{
    Color, Cursor, El, InputMode, ScrollSpec, Span, TextEdit, TextStyle, Tx, col, el, row, text,
    text_input,
};
use rune_kit::ScrollBar as _;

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
    ///
    /// Part of the row API the host uses when rendering custom groupings;
    /// exercised by this module's tests until a host feature needs it.
    #[allow(dead_code)]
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
    query: TextEdit,
    options: FindOptions,
    limit: usize,
    phase: SearchPhase,
    rows: Vec<SearchRow>,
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
            rows: Vec::new(),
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
    ///
    /// Part of the panel's programmatic surface (seeded queries); exercised
    /// by this module's tests until a host feature seeds one.
    #[allow(dead_code)]
    pub fn set_query(&mut self, query: impl Into<String>) {
        self.query = TextEdit::new(query.into());
    }

    /// How the query is matched.
    #[must_use]
    pub fn options(&self) -> FindOptions {
        self.options
    }

    /// Replaces the matching options for the next [`Self::begin`].
    #[cfg(test)]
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
    ///
    /// Read alongside [`Self::set_limit`]; exercised by this module's tests
    /// until the host surfaces the limit.
    #[allow(dead_code)]
    #[must_use]
    pub fn limit(&self) -> usize {
        self.limit
    }

    /// Replaces the hit limit for the next [`Self::begin`].
    ///
    /// Part of the panel's programmatic surface; exercised by this module's
    /// tests until the host surfaces the limit.
    #[allow(dead_code)]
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
        &self.rows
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
    ///
    /// Part of the result-inspection surface; exercised by this module's
    /// tests and the search host's threaded test.
    #[allow(dead_code)]
    #[must_use]
    pub fn open_revisions(&self) -> &BTreeMap<DocumentId, Revision> {
        &self.open_revisions
    }

    /// The first hit as an open request, for Enter in the query field.
    #[must_use]
    pub fn first_open_request(&self) -> Option<OpenRequest> {
        self.rows.iter().find_map(|row| match row {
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
        self.rows.clear();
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
    ///
    /// Part of the cancellation surface; the host currently supersedes scans
    /// through [`Self::begin`] instead of clearing explicitly.
    #[allow(dead_code)]
    pub fn clear(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        if let Some(cancel) = self.cancel.take() {
            cancel.cancel();
        }
        self.phase = SearchPhase::Idle;
        self.rows.clear();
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
        self.rows = group_search_results(&results);
        self.truncated = results.truncated;
        self.skipped = results.skipped;
        self.open_revisions = results.open_revisions;
        let files = self
            .rows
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
    ///
    /// Part of the task-inspection surface; exercised by this module's tests.
    #[allow(dead_code)]
    #[must_use]
    pub fn query(&self) -> &SearchQuery {
        &self.query
    }

    /// Requests that the scan stop at its next safe boundary.
    ///
    /// Part of the cancellation surface; the host supersedes tasks through
    /// `begin` instead of cancelling them directly.
    #[allow(dead_code)]
    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    /// Whether a stop was requested.
    ///
    /// Read alongside [`Self::cancel`]; exercised by this module's tests.
    #[allow(dead_code)]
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

/// The lifecycle of one outline build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OutlinePhase {
    /// No document is tracked.
    Idle,
    /// A build is running.
    Loading,
    /// The entries belong to [`Outline::revision`].
    Ready,
    /// The build was stopped.
    Cancelled,
    /// The document could not be read from the snapshot.
    Failed(String),
}

/// One heading of the current document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutlineEntry {
    /// Heading level, `1` to `6`.
    pub level: u8,
    /// Plain title text with markup removed.
    pub title: String,
    /// Document-unique anchor.
    pub slug: String,
    /// Whole heading node, including markers and line ending.
    pub range: Range<BufferOffset>,
    /// Start of the heading's source title: the caret target.
    pub target: BufferOffset,
}

impl OutlineEntry {
    /// The empty range a host should select to reveal the heading without
    /// selecting its title.
    #[must_use]
    pub fn caret_range(&self) -> Range<BufferOffset> {
        self.target..self.target
    }

    /// The title as shown, with a placeholder for an empty heading.
    #[must_use]
    pub fn display_title(&self) -> &str {
        if self.title.trim().is_empty() {
            UNTITLED_HEADING
        } else {
            &self.title
        }
    }
}

/// One document's outline built from `WorkspaceIndex`'s CST-derived outline.
pub struct Outline {
    path: Option<WorkspacePath>,
    revision: Option<Revision>,
    entries: Vec<OutlineEntry>,
    phase: OutlinePhase,
    generation: u64,
    cancel: Option<SearchCancel>,
}

impl Default for Outline {
    fn default() -> Self {
        Self::new()
    }
}

impl Outline {
    /// Creates an outline with no tracked document.
    #[must_use]
    pub fn new() -> Self {
        Self {
            path: None,
            revision: None,
            entries: Vec::new(),
            phase: OutlinePhase::Idle,
            generation: 0,
            cancel: None,
        }
    }

    /// The document this outline belongs to.
    #[must_use]
    pub fn path(&self) -> Option<&WorkspacePath> {
        self.path.as_ref()
    }

    /// The open-document revision the entries were built from, or `None` for
    /// a disk-only document.
    #[must_use]
    pub fn revision(&self) -> Option<Revision> {
        self.revision
    }

    /// Headings in document order.
    #[must_use]
    pub fn entries(&self) -> &[OutlineEntry] {
        &self.entries
    }

    /// The lifecycle of the last build.
    #[must_use]
    pub fn phase(&self) -> &OutlinePhase {
        &self.phase
    }

    /// Starts building the outline of `path` from an already-open document's
    /// cheap `O(1)` cloned `Rope` and `SyntaxTree`, avoiding a whole-workspace scan.
    pub fn begin_open(
        &mut self,
        path: WorkspacePath,
        text: pica_buffer::Rope,
        syntax: pica_markdown::SyntaxTree,
        revision: Revision,
    ) -> OutlineTask {
        self.generation = self.generation.wrapping_add(1);
        if let Some(cancel) = self.cancel.take() {
            cancel.cancel();
        }
        if self.path.as_ref() != Some(&path) {
            self.entries.clear();
            self.revision = None;
        }
        self.path = Some(path.clone());
        self.phase = OutlinePhase::Loading;
        let cancel = SearchCancel::new();
        self.cancel = Some(cancel.clone());
        OutlineTask {
            generation: self.generation,
            source: OutlineSource::Open {
                text,
                syntax,
                revision,
            },
            path,
            cancel,
        }
    }

    /// Starts building the outline of `path` from `snapshot`.
    ///
    /// A different path clears the previous entries immediately, so headings
    /// of one document are never shown under another. The returned task owns
    /// the snapshot and can run on a background executor.
    pub fn begin(&mut self, snapshot: WorkspaceSnapshot, path: WorkspacePath) -> OutlineTask {
        self.generation = self.generation.wrapping_add(1);
        if let Some(cancel) = self.cancel.take() {
            cancel.cancel();
        }
        if self.path.as_ref() != Some(&path) {
            self.entries.clear();
            self.revision = None;
        }
        self.path = Some(path.clone());
        self.phase = OutlinePhase::Loading;
        let cancel = SearchCancel::new();
        self.cancel = Some(cancel.clone());
        OutlineTask {
            generation: self.generation,
            source: OutlineSource::Snapshot(snapshot),
            path,
            cancel,
        }
    }

    /// Cancels any build and forgets the document.
    pub fn clear(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        if let Some(cancel) = self.cancel.take() {
            cancel.cancel();
        }
        self.path = None;
        self.revision = None;
        self.entries.clear();
        self.phase = OutlinePhase::Idle;
    }

    /// Publishes one worker result.
    ///
    /// `current_revision` must return the live revision of the open document
    /// at `path`, or `None` when it is not open. An outline built from an open
    /// document whose revision moved, or from disk text that has since been
    /// opened, is rejected as stale.
    pub fn publish(
        &mut self,
        run: OutlineRun,
        current_revision: impl Fn(&WorkspacePath) -> Option<Revision>,
    ) -> OutlinePublish {
        if run.generation != self.generation || self.path.as_ref() != Some(&run.path) {
            return OutlinePublish::Stale;
        }
        self.cancel = None;
        if run.cancelled {
            self.phase = OutlinePhase::Cancelled;
            return OutlinePublish::Cancelled;
        }
        let Some(document) = run.document else {
            self.phase =
                OutlinePhase::Failed("document is not readable in this workspace".to_owned());
            return OutlinePublish::Failed;
        };
        let current = current_revision(&run.path);
        let stale = match document.revision() {
            Some(revision) => current != Some(revision),
            None => current.is_some(),
        };
        if stale {
            self.phase = OutlinePhase::Loading;
            return OutlinePublish::Stale;
        }
        self.revision = document.revision();
        self.entries = document.entries().to_vec();
        self.phase = OutlinePhase::Ready;
        OutlinePublish::Applied
    }
}

/// What happened when an outline was published.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutlinePublish {
    /// The entries are now visible.
    Applied,
    /// The result belongs to an older generation, another path, or an open
    /// document that has moved; discard it.
    Stale,
    /// The build was stopped; no entries are shown.
    Cancelled,
    /// The document could not be read from the snapshot.
    Failed,
}

enum OutlineSource {
    Open {
        text: pica_buffer::Rope,
        syntax: pica_markdown::SyntaxTree,
        revision: Revision,
    },
    Snapshot(WorkspaceSnapshot),
}

/// An owned outline build over one immutable workspace snapshot or open CST.
pub struct OutlineTask {
    generation: u64,
    source: OutlineSource,
    path: WorkspacePath,
    cancel: SearchCancel,
}

impl OutlineTask {
    /// The generation this build belongs to.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The document being outlined.
    #[must_use]
    pub fn path(&self) -> &WorkspacePath {
        &self.path
    }

    /// Requests that the scan stop at its next safe boundary.
    ///
    /// Part of the cancellation surface; the host supersedes tasks through
    /// `begin` instead of cancelling them directly.
    #[allow(dead_code)]
    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    /// Whether a stop was requested.
    ///
    /// Read alongside [`Self::cancel`]; exercised by this module's tests.
    #[allow(dead_code)]
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }

    /// Extracts the target document's headings on the calling thread.
    ///
    /// For open documents this walks only the active document's shared CST via
    /// `pica_markdown::outline` (`O(headings)`), avoiding a whole-workspace scan.
    /// Disk-only documents fall back to `WorkspaceSnapshot::index_cancellable`.
    #[must_use]
    pub fn run(&self) -> OutlineRun {
        match &self.source {
            OutlineSource::Open {
                text,
                syntax,
                revision,
            } => {
                let cancelled = self.cancel.is_cancelled();
                let document = (!cancelled).then(|| OutlineDocument {
                    revision: Some(*revision),
                    entries: pica_markdown::outline(syntax, text)
                        .into_iter()
                        .map(|item| OutlineEntry {
                            level: item.level,
                            title: item.title,
                            slug: item.slug,
                            range: item.range,
                            target: item.title_range.start,
                        })
                        .collect(),
                });
                OutlineRun {
                    generation: self.generation,
                    path: self.path.clone(),
                    cancelled,
                    document,
                }
            }
            OutlineSource::Snapshot(snapshot) => {
                let index = snapshot.index_cancellable(&self.cancel, |_| {});
                let cancelled = self.cancel.is_cancelled();
                let document = index
                    .as_ref()
                    .and_then(|index| index.document(&self.path))
                    .map(|document| OutlineDocument {
                        revision: document.revision(),
                        entries: document
                            .outline()
                            .iter()
                            .map(|item| OutlineEntry {
                                level: item.level,
                                title: item.title.clone(),
                                slug: item.slug.clone(),
                                range: item.range.clone(),
                                target: item.title_range.start,
                            })
                            .collect(),
                    });
                OutlineRun {
                    generation: self.generation,
                    path: self.path.clone(),
                    cancelled,
                    document: if cancelled { None } else { document },
                }
            }
        }
    }
}

/// The result of one [`OutlineTask::run`].
pub struct OutlineRun {
    /// Generation shared with the originating [`Outline`].
    pub generation: u64,
    /// The document that was outlined.
    pub path: WorkspacePath,
    /// Whether a stop was requested before the index completed.
    pub cancelled: bool,
    /// The headings, or `None` when the document is not readable.
    pub document: Option<OutlineDocument>,
}

/// One document's extracted headings.
pub struct OutlineDocument {
    revision: Option<Revision>,
    entries: Vec<OutlineEntry>,
}

impl OutlineDocument {
    /// The open-document revision these headings describe.
    #[must_use]
    pub fn revision(&self) -> Option<Revision> {
        self.revision
    }

    /// The headings.
    #[must_use]
    pub fn entries(&self) -> &[OutlineEntry] {
        &self.entries
    }
}

/// Rune-native colours and type for the two panels.
///
/// These mirror the workbench's restrained tokens so the panels sit in the
/// same visual system without this module depending on the shell's private
/// theme type. A host may override any public field.
#[derive(Clone, Copy, Debug)]
pub struct SearchPalette {
    /// Whether dark surfaces are active.
    pub dark: bool,
    /// Panel background.
    pub canvas: Color,
    /// Field and row background.
    pub paper: Color,
    /// Primary text.
    pub ink: Color,
    /// Secondary text.
    pub muted: Color,
    /// Structural rules.
    pub rule: Color,
    /// Hover wash.
    pub hover: Color,
    /// Selected or active wash.
    pub active: Color,
    /// The single accent: focus, caret markers and match emphasis.
    pub accent: Color,
    /// Error text.
    pub error: Color,
    /// Row type.
    pub ui: TextStyle,
    /// Supporting type.
    pub detail: TextStyle,
}

impl SearchPalette {
    /// Derives the panel palette from the shared [`crate::theme::WorkbenchTheme`].
    #[must_use]
    pub fn from_theme(theme: crate::theme::WorkbenchTheme) -> Self {
        Self {
            dark: theme.dark,
            canvas: theme.canvas,
            paper: theme.paper,
            ink: theme.ink,
            muted: theme.muted,
            rule: theme.rule,
            hover: theme.hover,
            active: theme.active_tab,
            accent: theme.accent,
            error: theme.error,
            ui: theme.ui,
            detail: theme.detail,
        }
    }

    /// Resolves the palette for the current system appearance.
    #[cfg(test)]
    #[must_use]
    pub fn new(dark: bool) -> Self {
        Self::from_theme(crate::theme::WorkbenchTheme::new(dark))
    }
}

type SearchLens<S> = Rc<dyn for<'a> Fn(&'a mut S) -> &'a mut WorkspaceSearch>;
type OpenAny<S> = Rc<dyn Fn(&mut S, OpenRequest, &mut Tx) -> Result<DocumentId, String>>;
type ReportAny<S> = Rc<dyn Fn(&mut S, String, &mut Tx)>;
type ScheduleAny<S> = Rc<dyn Fn(&mut S, &mut Tx)>;

/// Builds the workspace search panel.
///
/// `search_lens` locates the [`WorkspaceSearch`] inside the host state.
/// `schedule` is the host's scheduling hook: it should capture
/// `WorkspaceSession::snapshot()`, call [`WorkspaceSearch::begin`], run the
/// returned task off this thread and publish its result. It is called when the
/// native query field changes.
///
/// `open` receives the chosen path and byte range and must open or activate
/// the document; it returns the document id on success. `report` receives the
/// `Display` of a failed open. `dark` resolves the settings theme choice
/// against the system appearance ([`crate::settings::resolved_dark`]).
#[cfg(test)]
pub fn search_view<S, E>(
    search: &WorkspaceSearch,
    dark: bool,
    search_lens: impl for<'a> Fn(&'a mut S) -> &'a mut WorkspaceSearch + 'static,
    schedule: impl Fn(&mut S, &mut Tx) + 'static,
    open: impl Fn(&mut S, OpenRequest, &mut Tx) -> Result<DocumentId, E> + 'static,
    report: impl Fn(&mut S, String, &mut Tx) + 'static,
) -> El
where
    S: 'static,
    E: fmt::Display + 'static,
{
    search_view_with_palette(
        search,
        SearchPalette::new(dark),
        search_lens,
        schedule,
        open,
        report,
    )
}

/// Builds the workspace search panel styled with an explicit [`SearchPalette`].
pub fn search_view_with_palette<S, E>(
    search: &WorkspaceSearch,
    palette: SearchPalette,
    search_lens: impl for<'a> Fn(&'a mut S) -> &'a mut WorkspaceSearch + 'static,
    schedule: impl Fn(&mut S, &mut Tx) + 'static,
    open: impl Fn(&mut S, OpenRequest, &mut Tx) -> Result<DocumentId, E> + 'static,
    report: impl Fn(&mut S, String, &mut Tx) + 'static,
) -> El
where
    S: 'static,
    E: fmt::Display + 'static,
{
    let lens: SearchLens<S> = Rc::new(search_lens);
    let schedule: ScheduleAny<S> = Rc::new(schedule);
    let open: OpenAny<S> = Rc::new(move |state, request, tx| {
        open(state, request, tx).map_err(|error| error.to_string())
    });
    let report: ReportAny<S> = Rc::new(report);

    let field = text_input(&search.query, palette.ui)
        .key(SEARCH_FIELD_KEY)
        .role("searchbox")
        .label(crate::i18n::tr("search.in_workspace"))
        .help(crate::i18n::tr("search.empty_description"))
        .placeholder(crate::i18n::tr("search.in_workspace"), palette.muted)
        .single_line()
        .input_mode(InputMode::Search)
        .color(palette.ink)
        .caret(palette.accent, palette.active)
        .w_full()
        .px(10.0)
        .py(6.0)
        .fill(palette.paper)
        .outline(1.0, 0.0, palette.rule)
        .radius(6.0)
        .focus_ring(1.5, 1.0, palette.accent)
        .on_edit({
            let lens = Rc::clone(&lens);
            move |host| lens(host).query_edit()
        })
        .on_input_change({
            let schedule = Rc::clone(&schedule);
            move |host, tx| schedule(host, tx)
        })
        .on_submit({
            let lens = Rc::clone(&lens);
            let open = Rc::clone(&open);
            let report = Rc::clone(&report);
            move |host, tx| {
                if let Some(request) = lens(host).first_open_request() {
                    activate(host, request, &open, &report, tx);
                }
            }
        });

    let total = search.rows().len();
    let mut body = col().w_full();
    match search.phase() {
        SearchPhase::Idle => body = body.child(idle_guidance(palette)),
        SearchPhase::Ready { hits: 0, .. } => {
            body = body.child(no_matches(search.query(), palette));
        }
        _ => {}
    }
    for (index, row_value) in search.rows().iter().enumerate() {
        body = body.child(result_row(
            row_value,
            index,
            total,
            palette,
            Rc::clone(&open),
            Rc::clone(&report),
        ));
    }

    let opts = search.options();
    let option_chip = |key: &'static str,
                       short: &'static str,
                       label: String,
                       active: bool,
                       toggle: Box<dyn Fn(&mut WorkspaceSearch)>| {
        let lens = Rc::clone(&lens);
        let schedule = Rc::clone(&schedule);
        row()
            .key(key)
            .role("checkbox")
            .label(label)
            .focusable(true)
            .min_h(24.0)
            .px(7.0)
            .center()
            .radius(4.0)
            .fill(if active {
                palette.active
            } else {
                palette.paper
            })
            .outline(1.0, 0.0, if active { palette.accent } else { palette.rule })
            .hover(palette.hover)
            .focus_ring(1.5, 1.0, palette.accent)
            .on_press_tx(move |host, tx| {
                toggle(lens(host));
                schedule(host, tx);
            })
            .child(
                text(short)
                    .font(palette.detail)
                    .color(if active {
                        palette.accent
                    } else {
                        palette.muted
                    })
                    .a11y_hidden(),
            )
    };
    let options_row = row()
        .w_full()
        .px(14.0)
        .pb(10.0)
        .gap(6.0)
        .items_center()
        .child(option_chip(
            SEARCH_CASE_KEY,
            "Aa",
            crate::i18n::tr("search.case"),
            opts.case_sensitive,
            Box::new(|s| {
                s.toggle_case_sensitive();
            }),
        ))
        .child(option_chip(
            SEARCH_WORD_KEY,
            "ab",
            crate::i18n::tr("search.whole_word"),
            opts.whole_word,
            Box::new(|s| {
                s.toggle_whole_word();
            }),
        ))
        .child(option_chip(
            SEARCH_REGEX_KEY,
            ".*",
            crate::i18n::tr("search.regex"),
            opts.regex,
            Box::new(|s| {
                s.toggle_regex();
            }),
        ));

    let (summary, failed) = summary(search);
    col()
        .key(SEARCH_KEY)
        .role("region")
        .label(crate::i18n::tr("search.in_workspace"))
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .fill(palette.canvas)
        .child(
            row()
                .w_full()
                .px(14.0)
                .pt(14.0)
                .pb(10.0)
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(
                    text(crate::i18n::tr("panels.search"))
                        .font(palette.ui)
                        .color(palette.ink),
                )
                .child(
                    text(summary.clone())
                        .key(SEARCH_STATUS_KEY)
                        .role("status")
                        .label(summary)
                        .font(palette.detail)
                        .color(if failed { palette.error } else { palette.muted }),
                ),
        )
        .child(row().w_full().px(14.0).pb(8.0).child(field))
        .child(options_row)
        .child(el().w_full().h(1.0).fill(palette.rule))
        .child(
            col()
                .key(SEARCH_RESULTS_KEY)
                .role("listbox")
                .label("Workspace search results")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .px(8.0)
                .py(8.0)
                .scroll(ScrollSpec::default())
                .scroll_anchor()
                .child(body),
        )
}

/// Optional CST + math rendering context for [`outline_view_with_math`].
#[derive(Clone, Copy)]
pub struct OutlineMathContext<'a> {
    /// Active document's immutable `Rope`.
    pub rope: &'a pica_buffer::Rope,
    /// Active document's canonical `pica-markdown` CST.
    pub tree: &'a pica_markdown::SyntaxTree,
    /// Shared asynchronous RaTeX math raster store.
    pub math: &'a crate::rich_islands::MathStore,
    /// Window display scale factor (`tx.scale()`).
    pub scale: f32,
}

/// Builds the current-document outline panel.
///
/// `refresh` is the host's scheduling hook: it should capture a workspace
/// snapshot, call [`Outline::begin`] for the active document and publish the
/// result.
///
/// Clicking a heading calls `open` with the heading's path and an empty range
/// at the heading title start, so the host reveals the heading without
/// selecting its title. `dark` resolves the settings theme choice against the
/// system appearance ([`crate::settings::resolved_dark`]).
#[cfg(test)]
pub fn outline_view<S, E>(
    outline: &Outline,
    dark: bool,
    refresh: impl Fn(&mut S, &mut Tx) + 'static,
    open: impl Fn(&mut S, OpenRequest, &mut Tx) -> Result<DocumentId, E> + 'static,
    report: impl Fn(&mut S, String, &mut Tx) + 'static,
) -> El
where
    S: 'static,
    E: fmt::Display + 'static,
{
    outline_view_with_math(outline, dark, None, refresh, open, report)
}

/// Builds the current-document outline panel, rendering inline LaTeX math
/// (`$...$`) inside outline headings using the active document's canonical CST
/// when `math_ctx` is provided.
///
/// `refresh` is the host's scheduling hook: it should capture a workspace
/// snapshot, call [`Outline::begin`] for the active document and publish the
/// result.
///
/// Clicking a heading calls `open` with the heading's path and an empty range
/// at the heading title start, so the host reveals the heading without
/// selecting its title. `dark` resolves the settings theme choice against the
/// system appearance ([`crate::settings::resolved_dark`]).
#[cfg(test)]
pub fn outline_view_with_math<S, E>(
    outline: &Outline,
    dark: bool,
    math_ctx: Option<OutlineMathContext<'_>>,
    refresh: impl Fn(&mut S, &mut Tx) + 'static,
    open: impl Fn(&mut S, OpenRequest, &mut Tx) -> Result<DocumentId, E> + 'static,
    report: impl Fn(&mut S, String, &mut Tx) + 'static,
) -> El
where
    S: 'static,
    E: fmt::Display + 'static,
{
    outline_view_inner(outline, dark, math_ctx, refresh, open, report, None)
}

/// Like [`outline_view_with_math`], styled with an explicit [`SearchPalette`] and dynamic
/// live-host heading resolution so the caller can memoize the outline panel across body-text shifts.
pub fn outline_view_with_palette_dynamic<S, E>(
    outline: &Outline,
    palette: SearchPalette,
    math_ctx: Option<OutlineMathContext<'_>>,
    refresh: impl Fn(&mut S, &mut Tx) + 'static,
    open: impl Fn(&mut S, OpenRequest, &mut Tx) -> Result<DocumentId, E> + 'static,
    report: impl Fn(&mut S, String, &mut Tx) + 'static,
    resolve_entry: impl Fn(&S, usize, &Tx) -> Option<OpenRequest> + 'static,
) -> El
where
    S: 'static,
    E: fmt::Display + 'static,
{
    outline_view_inner_palette(
        outline,
        palette,
        math_ctx,
        refresh,
        open,
        report,
        Some(Rc::new(resolve_entry)),
    )
}

type OutlineResolveAny<S> = Rc<dyn Fn(&S, usize, &Tx) -> Option<OpenRequest>>;

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn outline_view_inner<S, E>(
    outline: &Outline,
    dark: bool,
    math_ctx: Option<OutlineMathContext<'_>>,
    refresh: impl Fn(&mut S, &mut Tx) + 'static,
    open: impl Fn(&mut S, OpenRequest, &mut Tx) -> Result<DocumentId, E> + 'static,
    report: impl Fn(&mut S, String, &mut Tx) + 'static,
    resolve_entry: Option<OutlineResolveAny<S>>,
) -> El
where
    S: 'static,
    E: fmt::Display + 'static,
{
    outline_view_inner_palette(
        outline,
        SearchPalette::new(dark),
        math_ctx,
        refresh,
        open,
        report,
        resolve_entry,
    )
}

#[allow(clippy::too_many_arguments)]
fn outline_view_inner_palette<S, E>(
    outline: &Outline,
    palette: SearchPalette,
    math_ctx: Option<OutlineMathContext<'_>>,
    refresh: impl Fn(&mut S, &mut Tx) + 'static,
    open: impl Fn(&mut S, OpenRequest, &mut Tx) -> Result<DocumentId, E> + 'static,
    report: impl Fn(&mut S, String, &mut Tx) + 'static,
    resolve_entry: Option<OutlineResolveAny<S>>,
) -> El
where
    S: 'static,
    E: fmt::Display + 'static,
{
    let kit = crate::theme::WorkbenchTheme::new(palette.dark).kit();
    let refresh: ScheduleAny<S> = Rc::new(refresh);
    let open: OpenAny<S> = Rc::new(move |state, request, tx| {
        open(state, request, tx).map_err(|error| error.to_string())
    });
    let report: ReportAny<S> = Rc::new(report);

    let is_failed = matches!(outline.phase(), OutlinePhase::Failed(_));
    let retry_button = is_failed.then(|| {
        row()
            .key(OUTLINE_REFRESH_KEY)
            .role("button")
            .label(crate::i18n::tr("outline.refresh"))
            .help(crate::i18n::tr("outline.refresh"))
            .focusable(true)
            .h(22.0)
            .px(6.0)
            .center()
            .radius(4.0)
            .cursor(Cursor::Pointer)
            .hover(palette.hover)
            .press(palette.active)
            .focus_ring(1.5, 1.0, palette.accent)
            .on_press_tx({
                let refresh = Rc::clone(&refresh);
                move |host, tx| refresh(host, tx)
            })
            .child(
                text(crate::i18n::tr("outline.refresh"))
                    .font(TextStyle::new(11.0, 440.0).lh(14.0))
                    .color(palette.muted)
                    .a11y_hidden(),
            )
    });

    let count = outline.entries().len();
    let mut body = col().w_full().gap(2.0);
    match (
        outline.path(),
        outline.entries().is_empty(),
        outline.phase(),
    ) {
        (None, _, _) => body = body.child(no_document(palette)),
        (Some(path), true, OutlinePhase::Loading) => {
            body = body.child(loading(path, palette));
        }
        (Some(_), true, _) => body = body.child(no_headings(palette)),
        (Some(path), false, _) if count > 64 => {
            let entries: Rc<Vec<OutlineEntry>> = Rc::new(outline.entries().to_vec());
            let path_owned = path.clone();
            let math_owned =
                math_ctx.map(|m| (m.rope.clone(), m.tree.clone(), m.math.clone(), m.scale));
            let open_v = Rc::clone(&open);
            let report_v = Rc::clone(&report);
            let resolve_v = resolve_entry.as_ref().map(Rc::clone);
            body = col()
                .key("outline-virtual-rows")
                .w_full()
                .growth(rune::GrowthSpec::default())
                .virtual_rows(
                    count,
                    26.0,
                    |_s: &S, index: usize| std::borrow::Cow::Owned(format!("outline-vrow-{index}")),
                    move |_s: &S, index: usize| {
                        let Some(entry) = entries.get(index) else {
                            return col().w_full();
                        };
                        let mctx = math_owned.as_ref().map(|(rope, tree, math, scale)| {
                            OutlineMathContext {
                                rope,
                                tree,
                                math,
                                scale: *scale,
                            }
                        });
                        outline_row(
                            index,
                            count,
                            entry,
                            &path_owned,
                            palette,
                            mctx,
                            Rc::clone(&open_v),
                            Rc::clone(&report_v),
                            resolve_v.as_ref().map(Rc::clone),
                        )
                    },
                );
        }
        (Some(path), false, _) => {
            for (index, entry) in outline.entries().iter().enumerate() {
                body = body.child(outline_row(
                    index,
                    count,
                    entry,
                    path,
                    palette,
                    math_ctx,
                    Rc::clone(&open),
                    Rc::clone(&report),
                    resolve_entry.as_ref().map(Rc::clone),
                ));
            }
        }
    }

    let mut header = row()
        .w_full()
        .h(36.0)
        .px(12.0)
        .items_center()
        .justify_between()
        .gap(6.0)
        .child(
            row()
                .items_center()
                .gap(6.0)
                .child(
                    text(crate::i18n::tr("panels.outline"))
                        .font(TextStyle::new(11.5, 540.0).lh(15.0))
                        .color(palette.muted),
                )
                .child(
                    text(format!("{count}"))
                        .key(OUTLINE_COUNT_KEY)
                        .font(TextStyle::new(11.0, 440.0).lh(14.0).mono())
                        .color(palette.muted.alpha(0.62)),
                ),
        );
    if let Some(btn) = retry_button {
        header = header.child(btn);
    }

    let mut panel = col()
        .key(OUTLINE_KEY)
        .role("region")
        .label("Document outline")
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .fill(palette.canvas)
        .child(header);
    if let Some(status) = outline_status(outline) {
        let failed = matches!(outline.phase(), OutlinePhase::Failed(_));
        panel = panel.child(
            text(status.clone())
                .key(OUTLINE_STATUS_KEY)
                .role("status")
                .label(status)
                .font(palette.detail)
                .color(if failed { palette.error } else { palette.muted })
                .wrap_anywhere()
                .w_full()
                .px(12.0)
                .pb(8.0),
        );
    }
    let list_viewport = col()
        .key(OUTLINE_LIST_KEY)
        .role("listbox")
        .label("Document headings")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .pl(8.0)
        .pr(14.0)
        .pt(4.0)
        .pb(14.0)
        .scroll(ScrollSpec::default())
        .scroll_anchor()
        .scroll_edge_fade(12.0)
        .child(body);
    panel.child(
        list_viewport
            .scroll_bar_styled(rune_kit::ScrollBarStyle::scroll_view(&kit))
            .grow(1.0)
            .min_h(0.0),
    )
}

fn activate<S>(
    host: &mut S,
    request: OpenRequest,
    open: &OpenAny<S>,
    report: &ReportAny<S>,
    tx: &mut Tx,
) -> bool {
    match open(host, request, tx) {
        Ok(_) => true,
        Err(error) => {
            report(host, error, tx);
            false
        }
    }
}

fn result_row<S: 'static>(
    row_value: &SearchRow,
    index: usize,
    count: usize,
    palette: SearchPalette,
    open: OpenAny<S>,
    report: ReportAny<S>,
) -> El {
    match row_value {
        SearchRow::File { path, count: hits } => {
            let request = OpenRequest::new(path.clone(), None);
            row()
                .key(search_file_key(path))
                .role("option")
                .label(format!("{}: {hits} matches", path.as_str()))
                .position_in_set(index + 1, count)
                .focusable(true)
                .w_full()
                .min_h(30.0)
                .px(10.0)
                .items_center()
                .radius(4.0)
                .hover(palette.hover)
                .press(palette.hover)
                .focus_ring(1.5, 1.0, palette.accent)
                .on_press_tx(move |host, tx| {
                    activate(host, request.clone(), &open, &report, tx);
                })
                .child(
                    text(path.as_str())
                        .font(palette.ui)
                        .color(palette.ink)
                        .truncate()
                        .a11y_hidden(),
                )
        }
        SearchRow::Hit {
            path,
            range,
            line,
            preview,
        } => {
            let request = OpenRequest::new(path.clone(), Some(range.clone()));
            let mut spans = Vec::new();
            if preview.match_range.start < preview.match_range.end {
                spans.push(
                    Span::new(preview.match_range.start, preview.match_range.end)
                        .color(palette.accent)
                        .bold(),
                );
            }
            let location = crate::i18n::text(
                "search.line_location",
                &[
                    ("path".to_owned(), path.as_str().to_owned()),
                    ("line".to_owned(), line.saturating_add(1).to_string()),
                ],
                &format!("{} · line {}", path.as_str(), line.saturating_add(1)),
            );
            row()
                .key(search_hit_key(path, range))
                .role("option")
                .label(format!("{location}: {}", preview.text))
                .position_in_set(index + 1, count)
                .focusable(true)
                .w_full()
                .min_h(44.0)
                .px(10.0)
                .gap(8.0)
                .items_center()
                .radius(4.0)
                .hover(palette.hover)
                .press(palette.hover)
                .focus_ring(1.5, 1.0, palette.accent)
                .on_press_tx(move |host, tx| {
                    activate(host, request.clone(), &open, &report, tx);
                })
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text(preview.text.clone())
                                .font(palette.detail)
                                .color(palette.ink)
                                .truncate()
                                .spans(spans)
                                .a11y_hidden(),
                        )
                        .child(
                            text(location)
                                .font(palette.detail)
                                .color(palette.muted)
                                .truncate()
                                .a11y_hidden(),
                        ),
                )
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn outline_row<S: 'static>(
    index: usize,
    count: usize,
    entry: &OutlineEntry,
    path: &WorkspacePath,
    palette: SearchPalette,
    math_ctx: Option<OutlineMathContext<'_>>,
    open: OpenAny<S>,
    report: ReportAny<S>,
    resolve_entry: Option<OutlineResolveAny<S>>,
) -> El {
    let fallback_request = OpenRequest::new(path.clone(), Some(entry.caret_range()));
    let indent = f32::from(entry.level.saturating_sub(1)) * 12.0;
    let location = crate::i18n::text(
        "outline.heading_level",
        &[("level".to_owned(), entry.level.to_string())],
        &format!("Heading level {}", entry.level),
    );
    let (font, ink) = match entry.level {
        1 => (
            TextStyle::new(12.5, 560.0).lh(17.0),
            if entry.title.trim().is_empty() {
                palette.muted
            } else {
                palette.ink
            },
        ),
        2 => (
            TextStyle::new(12.0, 480.0).lh(17.0),
            if entry.title.trim().is_empty() {
                palette.muted
            } else {
                palette.ink.alpha(0.86)
            },
        ),
        3 => (
            TextStyle::new(11.5, 430.0).lh(16.0),
            if entry.title.trim().is_empty() {
                palette.muted
            } else {
                palette.ink.alpha(0.76)
            },
        ),
        _ => (TextStyle::new(11.5, 400.0).lh(16.0), palette.muted),
    };

    let title_el = build_outline_title(index, entry, font, ink, math_ctx);
    let clamped_level = entry.level.clamp(1, 6);
    let mut badge_theme = crate::theme::WorkbenchTheme::new(palette.dark);
    badge_theme.accent = palette.accent;
    let (badge_fill, badge_border, badge_ink) =
        badge_theme.heading_badge_colors(clamped_level, false);
    let level_tag = row()
        .key(format!("outline-level-{index}"))
        .w(21.0)
        .h(16.0)
        .shrink_by(0.0)
        .center()
        .radius(3.5)
        .fill(badge_fill)
        .border(1.0, badge_border)
        .child(
            text(format!("H{clamped_level}"))
                .font(TextStyle::new(9.5, 620.0).lh(11.0).mono())
                .color(badge_ink)
                .a11y_hidden(),
        );

    row()
        .key(outline_entry_key(index))
        .role("option")
        .label(format!("{}: {}", entry.display_title(), location))
        .position_in_set(index + 1, count)
        .focusable(true)
        .w_full()
        .min_w(0.0)
        .min_h(24.0)
        .pl(8.0 + indent)
        .pr(10.0)
        .py(3.0)
        .gap(6.0)
        .items_center()
        .radius(5.0)
        .clip_rounded(5.0)
        .cursor(Cursor::Pointer)
        .hover(palette.hover)
        .press(palette.active)
        .focus_ring(1.5, 1.0, palette.accent)
        .on_press_tx(move |host, tx| {
            let req = resolve_entry
                .as_ref()
                .and_then(|resolver| resolver(host, index, tx))
                .unwrap_or_else(|| fallback_request.clone());
            activate(host, req, &open, &report, tx);
        })
        .child(level_tag)
        .child(title_el)
}

fn build_outline_title(
    index: usize,
    entry: &OutlineEntry,
    font: TextStyle,
    ink: Color,
    math_ctx: Option<OutlineMathContext<'_>>,
) -> El {
    if let Some(mc) = math_ctx
        && let Some(pieces) =
            crate::rich_islands::heading_inline_pieces(mc.rope, mc.tree, entry.range.start)
        && pieces
            .iter()
            .any(|p| matches!(p, crate::rich_islands::HeadingPiece::InlineMath(_)))
    {
        let mut display = String::new();
        let mut inline_boxes: Vec<(usize, rune::InlineBox, El)> = Vec::new();
        // Keep inline math boxes strictly inside even minimum-width outline rails
        // while preserving their exact aspect ratio.
        const OUTLINE_MATH_MAX_W: f32 = 132.0;
        for (piece_idx, piece) in pieces.into_iter().enumerate() {
            match piece {
                crate::rich_islands::HeadingPiece::Text(t) => display.push_str(&t),
                crate::rich_islands::HeadingPiece::InlineMath(latex) => {
                    if let Some((raw_w, raw_h, raw_baseline, math_el)) =
                        crate::rich_islands::inline_math_box_sized(
                            mc.math, &latex, font.size, ink, mc.scale,
                        )
                    {
                        let scale_fit = if raw_w > OUTLINE_MATH_MAX_W {
                            OUTLINE_MATH_MAX_W / raw_w
                        } else {
                            1.0
                        };
                        let w = (raw_w * scale_fit).max(4.0);
                        let h = (raw_h * scale_fit).max(8.0);
                        let baseline = (raw_baseline * scale_fit).clamp(0.0, h);
                        let fitted_el = if scale_fit < 0.999 {
                            math_el.w(w).h(h)
                        } else {
                            math_el
                        };
                        let at = display.len();
                        let key = format!("outline-math-{index}-{piece_idx}");
                        inline_boxes.push((
                            at,
                            rune::InlineBox::new(w + 3.0, h).baseline(baseline),
                            row().key(key).px(1.5).items_center().child(fitted_el),
                        ));
                    } else {
                        // Keep raw LaTeX readable while typesetting (~2-10ms).
                        display.push_str(&latex);
                    }
                }
            }
        }
        let mut t = text(display).font(font).color(ink).grow(1.0).min_w(0.0);
        if inline_boxes.is_empty() {
            t = t.truncate().a11y_hidden();
        } else {
            // Wrap headings that contain rasterized inline math so Parley never
            // elides trailing math boxes to 0x0 under single-line ellipsis truncation.
            t = t.wrap_anywhere();
        }
        for (at, slot, widget) in inline_boxes {
            t = t.inline(at, slot, widget);
        }
        return t;
    }

    text(entry.display_title().to_owned())
        .font(font)
        .color(ink)
        .grow(1.0)
        .min_w(0.0)
        .truncate()
        .a11y_hidden()
}

fn outline_status(outline: &Outline) -> Option<String> {
    match outline.phase() {
        OutlinePhase::Loading if !outline.entries().is_empty() => Some(crate::i18n::text(
            "outline.refreshing",
            &[(
                "path".to_owned(),
                outline
                    .path()
                    .map_or("the document", WorkspacePath::as_str)
                    .to_owned(),
            )],
            "Refreshing headings…",
        )),
        OutlinePhase::Loading => None,
        OutlinePhase::Cancelled => Some(crate::i18n::tr("outline.stopped")),
        OutlinePhase::Failed(error) => Some(error.clone()),
        OutlinePhase::Idle | OutlinePhase::Ready => None,
    }
}

fn summary(search: &WorkspaceSearch) -> (String, bool) {
    match search.phase() {
        SearchPhase::Idle => (
            if search.query().trim().is_empty() {
                crate::i18n::tr("search.idle_hint")
            } else {
                crate::i18n::tr("search.press_enter")
            },
            false,
        ),
        SearchPhase::Searching => (crate::i18n::tr("search.searching"), false),
        SearchPhase::Cancelled => (crate::i18n::tr("search.stopped"), false),
        SearchPhase::Failed(error) => (error.clone(), true),
        SearchPhase::Ready { hits, files } => {
            let mut summary = if crate::i18n::current_locale() == crate::i18n::ENGLISH {
                let match_word = if *hits == 1 { "match" } else { "matches" };
                let file_word = if *files == 1 { "file" } else { "files" };
                format!("{hits} {match_word} in {files} {file_word}")
            } else {
                let more = if search.truncated() { "+" } else { "" };
                crate::i18n::text(
                    "search.summary",
                    &[
                        ("hits".to_owned(), hits.to_string()),
                        ("more".to_owned(), more.to_owned()),
                        ("files".to_owned(), files.to_string()),
                    ],
                    &format!("{hits}{more} results in {files} files"),
                )
            };
            if search.truncated() {
                summary.push_str(&crate::i18n::tr("search.limited_suffix"));
            }
            if !search.skipped().is_empty() {
                summary.push_str(&crate::i18n::text(
                    "search.unreadable_suffix",
                    &[("count".to_owned(), search.skipped().len().to_string())],
                    &format!(" · {} unreadable", search.skipped().len()),
                ));
            }
            (summary, false)
        }
    }
}

fn idle_guidance(palette: SearchPalette) -> El {
    let title = crate::i18n::tr("search.empty_title");
    let desc = crate::i18n::tr("search.empty_description");
    col()
        .key(SEARCH_IDLE_KEY)
        .role("status")
        .label(format!("{title}. {desc}"))
        .w_full()
        .px(12.0)
        .py(22.0)
        .gap(8.0)
        .child(
            text(title)
                .font(palette.ui)
                .color(palette.ink)
                .wrap_anywhere()
                .a11y_hidden(),
        )
        .child(
            text(desc)
                .font(palette.detail)
                .color(palette.muted)
                .wrap_anywhere()
                .a11y_hidden(),
        )
}

fn no_matches(_query: &str, palette: SearchPalette) -> El {
    let title = crate::i18n::tr("search.no_results");
    let desc = crate::i18n::tr("search.no_results_description");
    col()
        .key(SEARCH_EMPTY_KEY)
        .role("status")
        .label(format!("{title}. {desc}"))
        .w_full()
        .px(12.0)
        .py(22.0)
        .gap(8.0)
        .child(
            text(title)
                .font(palette.ui)
                .color(palette.ink)
                .wrap_anywhere()
                .a11y_hidden(),
        )
        .child(
            text(desc)
                .font(palette.detail)
                .color(palette.muted)
                .wrap_anywhere()
                .a11y_hidden(),
        )
}

fn no_document(palette: SearchPalette) -> El {
    let title = crate::i18n::tr("outline.no_document");
    let desc = crate::i18n::tr("outline.no_document_description");
    col()
        .key(OUTLINE_NO_DOCUMENT_KEY)
        .role("status")
        .label(format!("{title}. {desc}"))
        .w_full()
        .px(12.0)
        .py(22.0)
        .child(
            text(title)
                .font(palette.ui)
                .color(palette.ink)
                .a11y_hidden(),
        )
}

fn no_headings(palette: SearchPalette) -> El {
    let title = crate::i18n::tr("outline.empty");
    let desc = crate::i18n::tr("outline.empty_description");
    col()
        .key(OUTLINE_EMPTY_KEY)
        .role("status")
        .label(format!("{title}. {desc}"))
        .w_full()
        .px(12.0)
        .py(22.0)
        .child(
            text(title)
                .font(palette.ui)
                .color(palette.ink)
                .a11y_hidden(),
        )
}

fn loading(path: &WorkspacePath, palette: SearchPalette) -> El {
    let label = crate::i18n::text(
        "outline.refreshing",
        &[("path".to_owned(), path.as_str().to_owned())],
        &format!("Refreshing headings of {}…", path.as_str()),
    );
    col()
        .key(OUTLINE_LOADING_KEY)
        .role("status")
        .label(label.clone())
        .w_full()
        .px(12.0)
        .py(22.0)
        .child(
            text(label)
                .font(palette.detail)
                .color(palette.muted)
                .a11y_hidden(),
        )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use std::fs;

    use pica_buffer::{TextEdit as BufferEdit, Timestamp, Transaction};
    use pica_workspace::{WorkspaceConfig, WorkspaceSession};
    use rune::{Cx, Env, Runtime};
    use tempfile::TempDir;

    use super::*;

    struct Fixture {
        _temp: TempDir,
        session: WorkspaceSession,
    }

    impl Fixture {
        fn new(files: &[(&str, &str)]) -> Self {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().join("workspace");
            fs::create_dir(&root).unwrap();
            for (relative, contents) in files {
                let path = root.join(relative);
                if let Some(parent) = path.parent() {
                    fs::create_dir_all(parent).unwrap();
                }
                fs::write(path, contents).unwrap();
            }
            let session = WorkspaceSession::open(&root, WorkspaceConfig::default()).unwrap();
            Self {
                _temp: temp,
                session,
            }
        }

        fn path(&self, relative: &str) -> WorkspacePath {
            self.session.resolve(relative).unwrap()
        }

        fn open(&mut self, relative: &str) -> (WorkspacePath, DocumentId) {
            let path = self.path(relative);
            let id = self.session.open_document(&path).unwrap();
            (path, id)
        }

        fn append(&mut self, id: DocumentId, text: &str) {
            let document = self.session.document_mut(id).unwrap();
            let end = document.text().end();
            let transaction =
                Transaction::new(vec![BufferEdit::replace(end..end, text.to_owned())]);
            document
                .commit(None, &transaction, None, Timestamp::from_millis(1))
                .unwrap();
        }

        fn current(&self, id: DocumentId) -> Option<Revision> {
            self.session
                .document(id)
                .map(|document| document.revision())
        }

        fn open_revision(&self, path: &WorkspacePath) -> Option<Revision> {
            self.session.find_open(path).and_then(|id| self.current(id))
        }
    }

    fn search_with(query: &str) -> WorkspaceSearch {
        let mut search = WorkspaceSearch::new();
        search.set_query(query);
        search
    }

    fn publish_search(
        fixture: &Fixture,
        search: &mut WorkspaceSearch,
        task: SearchTask,
    ) -> SearchPublish {
        search.publish(task.run(), |id| fixture.current(id))
    }

    fn hit_rows(search: &WorkspaceSearch) -> Vec<(WorkspacePath, Range<BufferOffset>, Preview)> {
        search
            .rows()
            .iter()
            .filter_map(|row| match row {
                SearchRow::Hit {
                    path,
                    range,
                    preview,
                    ..
                } => Some((path.clone(), range.clone(), preview.clone())),
                SearchRow::File { .. } => None,
            })
            .collect()
    }

    #[test]
    fn search_finds_unsaved_open_text_with_utf8_offsets_and_preview() {
        let mut fixture = Fixture::new(&[
            ("笔记/旅行 🙂.md", "# 磁盘\n\n旧内容\n"),
            ("notes/plain.md", "RUNE only on disk\n"),
        ]);
        let (path, id) = fixture.open("笔记/旅行 🙂.md");
        fixture.append(id, "新🙂RUNE\n");

        let mut search = search_with("🙂rune");
        let task = search.begin(fixture.session.snapshot()).unwrap();
        assert_eq!(task.generation(), 1);
        assert_eq!(task.query().pattern, "🙂rune");
        assert_eq!(
            publish_search(&fixture, &mut search, task),
            SearchPublish::Applied
        );
        assert_eq!(search.phase(), &SearchPhase::Ready { hits: 1, files: 1 });
        assert_eq!(
            search.open_revisions().get(&id),
            fixture.current(id).as_ref()
        );

        let found = hit_rows(&search);
        assert_eq!(found.len(), 1);
        let (hit_path, hit_range, preview) = &found[0];
        assert_eq!(hit_path, &path);
        let text = fixture.session.document(id).unwrap().text().to_string();
        assert_eq!(
            text.get(hit_range.start.get()..hit_range.end.get()),
            Some("🙂RUNE")
        );
        assert_eq!(
            preview.text.get(preview.match_range.clone()),
            Some("🙂RUNE")
        );
        assert!(preview.text.is_char_boundary(preview.match_range.start));
        assert!(preview.text.is_char_boundary(preview.match_range.end));
        assert!(!preview.cut_start);
        assert!(!preview.cut_end);
        match &search.rows()[0] {
            SearchRow::File {
                path: heading,
                count,
            } => {
                assert_eq!(heading, &path);
                assert_eq!(*count, 1);
            }
            SearchRow::Hit { .. } => panic!("a file heading must come first"),
        }
        let request = search.first_open_request().unwrap();
        assert_eq!(&request.path, &path);
        assert_eq!(request.range.as_ref(), Some(hit_range));
        assert!(search.skipped().is_empty());
        assert!(!search.truncated());
    }

    #[test]
    fn stale_search_revision_is_rejected_and_rescheduled() {
        let mut fixture = Fixture::new(&[("note.md", "alpha 🙂\n")]);
        let (path, id) = fixture.open("note.md");
        fixture.append(id, "内存🙂RUNE\n");

        let mut search = search_with("RUNE");
        let stale_task = search.begin(fixture.session.snapshot()).unwrap();
        fixture.append(id, "追加\n");
        assert_eq!(
            search.publish(stale_task.run(), |open| fixture.current(open)),
            SearchPublish::Stale
        );
        assert!(search.rows().is_empty());
        assert_eq!(search.phase(), &SearchPhase::Searching);

        let task = search.begin(fixture.session.snapshot()).unwrap();
        assert_eq!(task.generation(), 2);
        assert_eq!(
            publish_search(&fixture, &mut search, task),
            SearchPublish::Applied
        );
        assert_eq!(search.phase(), &SearchPhase::Ready { hits: 1, files: 1 });
        let found = hit_rows(&search);
        let text = fixture.session.document(id).unwrap().text().to_string();
        assert_eq!(
            text.get(found[0].1.start.get()..found[0].1.end.get()),
            Some("RUNE")
        );
        assert_eq!(found[0].0, path);

        let stale = SearchRun {
            generation: 1,
            result: Err(WorkspaceError::Cancelled),
        };
        assert_eq!(
            search.publish(stale, |open| fixture.current(open)),
            SearchPublish::Stale
        );
    }

    #[test]
    fn blank_queries_are_idle_and_cancelled_scans_publish_nothing() {
        let fixture = Fixture::new(&[("note.md", "RUNE\n")]);
        let mut search = WorkspaceSearch::new();
        search.set_query("   ");
        assert!(search.begin(fixture.session.snapshot()).is_none());
        assert_eq!(search.phase(), &SearchPhase::Idle);

        search.set_query("RUNE");
        let task = search.begin(fixture.session.snapshot()).unwrap();
        task.cancel();
        assert!(task.is_cancelled());
        assert_eq!(
            search.publish(task.run(), |_| None),
            SearchPublish::Cancelled
        );
        assert!(search.rows().is_empty());
        assert_eq!(search.phase(), &SearchPhase::Cancelled);

        search.clear();
        assert_eq!(search.phase(), &SearchPhase::Idle);
        assert!(search.rows().is_empty());
    }

    #[test]
    fn outline_reads_unsaved_headings_with_cst_ranges_and_rejects_stale_runs() {
        let mut fixture = Fixture::new(&[(
            "大纲/旅行 🙂.md",
            "# 旅行 🙂\n\n## 计划\n\n### 详细\n\n正文\n",
        )]);
        let (path, id) = fixture.open("大纲/旅行 🙂.md");
        fixture.append(id, "## 新增🙂\n");

        let mut outline = Outline::new();
        let task = outline.begin(fixture.session.snapshot(), path.clone());
        assert_eq!(task.path(), &path);
        assert_eq!(
            outline.publish(task.run(), |asked| fixture.open_revision(asked)),
            OutlinePublish::Applied
        );
        assert_eq!(outline.phase(), &OutlinePhase::Ready);
        assert_eq!(outline.path(), Some(&path));
        assert_eq!(outline.revision(), fixture.current(id));

        let titles: Vec<&str> = outline
            .entries()
            .iter()
            .map(|entry| entry.title.as_str())
            .collect();
        assert_eq!(titles, ["旅行 🙂", "计划", "详细", "新增🙂"]);
        let levels: Vec<u8> = outline.entries().iter().map(|entry| entry.level).collect();
        assert_eq!(levels, [1, 2, 3, 2]);
        assert_eq!(outline.entries()[3].slug, "新增");

        let text = fixture.session.document(id).unwrap().text().to_string();
        for entry in outline.entries() {
            assert!(text.is_char_boundary(entry.target.get()));
            assert!(
                text.get(entry.target.get()..)
                    .is_some_and(|rest| rest.starts_with(&entry.title)),
                "{:?} does not start at its title target",
                entry.title
            );
            let start = entry.range.start.get();
            let end = entry.range.end.get();
            assert!(start < end);
            assert!(text.is_char_boundary(start));
            assert!(text.is_char_boundary(end));
            assert_eq!(entry.caret_range(), entry.target..entry.target);
        }

        let stale_task = outline.begin(fixture.session.snapshot(), path.clone());
        fixture.append(id, "更多\n");
        assert_eq!(
            outline.publish(stale_task.run(), |asked| fixture.open_revision(asked)),
            OutlinePublish::Stale
        );
        assert_eq!(outline.phase(), &OutlinePhase::Loading);

        let task = outline.begin(fixture.session.snapshot(), path.clone());
        assert_eq!(
            outline.publish(task.run(), |asked| fixture.open_revision(asked)),
            OutlinePublish::Applied
        );
        assert_eq!(outline.entries().len(), 4);
    }

    #[test]
    fn outline_of_a_disk_only_document_has_no_revision() {
        let fixture = Fixture::new(&[("磁盘.md", "## 只有磁盘\n\n正文\n")]);
        let path = fixture.path("磁盘.md");
        let mut outline = Outline::new();
        let task = outline.begin(fixture.session.snapshot(), path.clone());
        assert_eq!(
            outline.publish(task.run(), |_| None),
            OutlinePublish::Applied
        );
        assert_eq!(outline.revision(), None);
        assert_eq!(outline.entries().len(), 1);
        assert_eq!(outline.entries()[0].title, "只有磁盘");
        assert_eq!(outline.entries()[0].level, 2);
        assert_eq!(outline.entries()[0].display_title(), "只有磁盘");

        let mut missing = Outline::new();
        let absent = fixture.path("note.md");
        let task = missing.begin(fixture.session.snapshot(), absent);
        assert_eq!(
            missing.publish(task.run(), |_| None),
            OutlinePublish::Failed
        );
        assert!(matches!(missing.phase(), OutlinePhase::Failed(_)));
    }

    #[test]
    fn empty_headings_use_the_placeholder_and_keep_a_valid_target() {
        let mut fixture = Fixture::new(&[("empty.md", "#\n\n##  🙂  \n\n正文\n")]);
        let (path, id) = fixture.open("empty.md");
        let mut outline = Outline::new();
        let task = outline.begin(fixture.session.snapshot(), path.clone());
        assert_eq!(
            outline.publish(task.run(), |asked| fixture.open_revision(asked)),
            OutlinePublish::Applied
        );
        let entries = outline.entries();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].title, "");
        assert_eq!(entries[0].display_title(), UNTITLED_HEADING);
        assert_eq!(entries[0].slug, "section");
        let text = fixture.session.document(id).unwrap().text().to_string();
        for entry in entries {
            assert!(text.is_char_boundary(entry.target.get()));
            assert!(text.is_char_boundary(entry.range.start.get()));
            assert!(text.is_char_boundary(entry.range.end.get()));
        }
    }

    struct ViewApp {
        session: WorkspaceSession,
        search: WorkspaceSearch,
        outline: Outline,
        last_open: Option<OpenRequest>,
        reported: Option<String>,
    }

    fn view_app(state: &ViewApp, cx: &mut Cx<ViewApp>) -> El {
        row()
            .w_full()
            .h_full()
            .child(el().w(430.0).h_full().child(search_view(
                &state.search,
                cx.system_dark(),
                |state: &mut ViewApp| &mut state.search,
                |_, _| {},
                |state, request, _tx| -> Result<DocumentId, String> {
                    state.last_open = Some(request);
                    Err("not opened in this fixture".to_owned())
                },
                |state, message, _tx| state.reported = Some(message),
            )))
            .child(
                el().key("outline-host")
                    .w(330.0)
                    .h_full()
                    .child(outline_view(
                        &state.outline,
                        cx.system_dark(),
                        |_: &mut ViewApp, _: &mut Tx| {},
                        |state, request, _tx| -> Result<DocumentId, String> {
                            state.last_open = Some(request);
                            Err("not opened in this fixture".to_owned())
                        },
                        |state, message, _tx| state.reported = Some(message),
                    )),
            )
    }

    fn harness(app: ViewApp) -> Runtime<ViewApp> {
        let mut runtime = Runtime::new(app, view_app, (760.0, 620.0), Env::new(false, 1.0));
        runtime.frame(0.0);
        runtime
    }

    fn element(runtime: &Runtime<ViewApp>, key: &str) -> rune::ElementInfo {
        runtime
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key) && !element.exiting)
            .unwrap_or_else(|| panic!("missing element {key:?}"))
    }

    #[test]
    fn views_render_results_and_outline_and_report_open_requests() {
        let mut fixture = Fixture::new(&[("note.md", "# 标题 🙂\n\nalpha 🙂 alpha\n")]);
        let (path, _id) = fixture.open("note.md");
        let mut search = search_with("alpha");
        let task = search.begin(fixture.session.snapshot()).unwrap();
        assert_eq!(
            search.publish(task.run(), |open| fixture.current(open)),
            SearchPublish::Applied
        );
        let hit_range = hit_rows(&search)[0].1.clone();

        let mut outline = Outline::new();
        let outline_task = outline.begin(fixture.session.snapshot(), path.clone());
        assert_eq!(
            outline.publish(outline_task.run(), |asked| fixture.open_revision(asked)),
            OutlinePublish::Applied
        );
        assert_eq!(outline.entries().len(), 1);
        let target = outline.entries()[0].target;

        let mut runtime = harness(ViewApp {
            session: fixture.session,
            search,
            outline,
            last_open: None,
            reported: None,
        });

        assert_eq!(element(&runtime, SEARCH_KEY).role, "region");
        assert_eq!(
            element(&runtime, SEARCH_STATUS_KEY).text.as_deref(),
            Some("2 matches in 1 file")
        );
        assert_eq!(element(&runtime, &search_file_key(&path)).role, "option");
        let hit = element(&runtime, &search_hit_key(&path, &hit_range));
        assert_eq!(hit.role, "option");
        assert!(
            hit.label
                .as_deref()
                .is_some_and(|label| label.contains("alpha"))
        );

        // The fixture's open callback records the request and fails, so each
        // click proves both the request payload and the error report path.
        runtime.click(&search_hit_key(&path, &hit_range));
        let request = runtime.state.last_open.clone().unwrap();
        assert_eq!(request.path, path);
        assert_eq!(request.range.as_ref(), Some(&hit_range));
        assert_eq!(
            runtime.state.reported.as_deref(),
            Some("not opened in this fixture")
        );

        runtime.state.reported = None;
        runtime.click(&search_file_key(&path));
        assert_eq!(runtime.state.last_open.as_ref().unwrap().range, None);
        assert_eq!(
            runtime.state.reported.as_deref(),
            Some("not opened in this fixture")
        );

        runtime.state.reported = None;
        runtime.click(&outline_entry_key(0));
        let request = runtime.state.last_open.clone().unwrap();
        assert_eq!(request.path, path);
        assert_eq!(request.range, Some(target..target));
        assert_eq!(
            runtime.state.reported.as_deref(),
            Some("not opened in this fixture")
        );
        assert_eq!(element(&runtime, OUTLINE_KEY).role, "region");
        assert_eq!(
            element(&runtime, OUTLINE_COUNT_KEY).text.as_deref(),
            Some("1")
        );
    }

    #[test]
    fn search_options_limits_grouping_and_outline_cancellation_stay_consistent() {
        let fixture = Fixture::new(&[("a.md", "RUNErune RUNE\n"), ("b.md", "rune 🙂\n")]);
        let mut search = WorkspaceSearch::new();
        search.set_limit(1);
        assert_eq!(search.limit(), 1);
        search.set_options(FindOptions {
            case_sensitive: true,
            whole_word: false,
            regex: false,
        });
        assert_eq!(
            search.options(),
            FindOptions {
                case_sensitive: true,
                whole_word: false,
                regex: false,
            }
        );
        search.set_query("RUNE");
        let task = search.begin(fixture.session.snapshot()).unwrap();
        assert_eq!(search.publish(task.run(), |_| None), SearchPublish::Applied);
        assert!(search.truncated());
        assert_eq!(search.phase(), &SearchPhase::Ready { hits: 1, files: 1 });
        assert_eq!(
            search.rows()[0].path().as_str(),
            search.rows()[1].path().as_str()
        );

        let path = fixture.path("a.md");
        let mut outline = Outline::new();
        let task = outline.begin(fixture.session.snapshot(), path.clone());
        assert_eq!(task.generation(), 1);
        task.cancel();
        assert!(task.is_cancelled());
        assert_eq!(
            outline.publish(task.run(), |_| None),
            OutlinePublish::Cancelled
        );
        assert_eq!(outline.phase(), &OutlinePhase::Cancelled);
        assert!(outline.entries().is_empty());
        outline.clear();
        assert_eq!(outline.path(), None);
        assert_eq!(outline.phase(), &OutlinePhase::Idle);
    }

    #[test]
    fn empty_states_explain_what_to_do_and_enter_opens_the_first_hit() {
        let fixture = Fixture::new(&[("note.md", "alpha\n")]);
        let path = fixture.path("note.md");
        let mut runtime = harness(ViewApp {
            session: fixture.session,
            search: WorkspaceSearch::new(),
            outline: Outline::new(),
            last_open: None,
            reported: None,
        });
        assert_eq!(element(&runtime, SEARCH_IDLE_KEY).role, "status");
        assert_eq!(element(&runtime, OUTLINE_NO_DOCUMENT_KEY).role, "status");

        let mut search = search_with("alpha");
        let task = search.begin(runtime.state.session.snapshot()).unwrap();
        assert_eq!(search.publish(task.run(), |_| None), SearchPublish::Applied);
        let first = search.first_open_request().unwrap();
        runtime.update(|state, _| state.search = search);
        runtime.frame(1.0 / 60.0);
        assert_eq!(
            element(&runtime, SEARCH_STATUS_KEY).text.as_deref(),
            Some("1 match in 1 file")
        );
        assert_eq!(first.path, path);
    }

    #[test]
    fn outline_view_with_math_renders_inline_formulas_in_headings() {
        let md =
            "# 微分方程 $y'' + y = 0$\n\n## 傅里叶变换 $\\hat{f}(\\xi)$\n\n### 均值定理 $f'(c)$\n";
        let mut fixture = Fixture::new(&[("math.md", md)]);
        let (path, doc_id) = fixture.open("math.md");
        let mut outline = Outline::new();
        let task = outline.begin(fixture.session.snapshot(), path.clone());
        assert_eq!(
            outline.publish(task.run(), |asked| fixture.open_revision(asked)),
            OutlinePublish::Applied
        );
        let session = fixture.session;

        let math = crate::rich_islands::MathStore::new();
        let theme = crate::theme::WorkbenchTheme::new(true);
        for (level, src) in [(1_u8, "y'' + y = 0"), (2, r"\hat{f}(\xi)"), (3, "f'(c)")] {
            let (sz, col) = crate::rich_islands::outline_heading_style(level, theme);
            let _ = crate::rich_islands::inline_math_box_sized(&math, src, sz, col, 2.0);
        }
        let start = std::time::Instant::now();
        while !math.is_settled() {
            math.poll();
            assert!(start.elapsed() < std::time::Duration::from_secs(5));
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        math.poll();

        struct App {
            session: WorkspaceSession,
            doc_id: DocumentId,
            outline: Outline,
            math: crate::rich_islands::MathStore,
        }
        fn view(s: &App, _cx: &mut Cx<App>) -> El {
            let doc = s.session.document(s.doc_id).unwrap();
            let id = s.doc_id;
            outline_view_with_math(
                &s.outline,
                true,
                Some(OutlineMathContext {
                    rope: doc.text(),
                    tree: doc.syntax(),
                    math: &s.math,
                    scale: 2.0,
                }),
                |_: &mut App, _| {},
                move |_: &mut App, _, _| Ok::<DocumentId, String>(id),
                |_: &mut App, _, _| {},
            )
        }
        let mut rt = Runtime::new(
            App {
                session,
                doc_id,
                outline,
                math,
            },
            view,
            (320.0, 500.0),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);
        let imgs: Vec<String> = rt
            .elements()
            .into_iter()
            .filter(|e| e.role == "img")
            .filter_map(|e| e.label)
            .collect();
        for expected in ["y'' + y = 0", r"\hat{f}(\xi)", "f'(c)"] {
            assert!(
                imgs.iter().any(|l| l == expected),
                "outline heading formula `{expected}` must render as inline img widget; got {imgs:?}"
            );
        }
    }
}
