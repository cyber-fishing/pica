//! Find and replace over raw buffer text (docs §10.1).
//!
//! This searches the text exactly as stored; it never parses Markdown. The
//! search runs row by row, so the document is never copied into one `String`
//! and a match never spans a line break in this version.
//!
//! Long documents are searched off the UI thread: [`FindState::begin_query`]
//! hands out a [`FindJob`] that scans an immutable [`Rope`] snapshot, and
//! [`FindState::publish`] installs its result for the revision it ran on.

mod index;
use index::Index;
use std::borrow::Cow;
use std::ops::Range;
use std::sync::Arc;

use pica_buffer::{BufferOffset, Revision, Rope, TextEdit, TextSource, Transaction, UndoPolicy};
use regex::Regex;

/// Options that shape how a query is matched.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct FindOptions {
    /// Match letter case exactly.
    pub case_sensitive: bool,
    /// Match only whole words.
    pub whole_word: bool,
    /// Treat the query as a regular expression instead of literal text.
    pub regex: bool,
}

/// Why a query could not be compiled.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum FindError {
    /// The regular expression is invalid.
    #[error("invalid search pattern: {0}")]
    InvalidPattern(String),
}

/// A query and its matches in one text revision.
#[derive(Clone, Debug, Default)]
pub struct FindState {
    query: String,
    options: FindOptions,
    pattern: Option<Regex>,
    hits: FindHighlights,
    searched: Option<Revision>,
}

/// Cheap immutable snapshot of the matches and active index for a frame.
/// Clones share the ordered ranges, including across selection changes.
#[derive(Clone, Debug, Default)]
pub struct FindHighlights {
    ranges: Option<Arc<Index>>,
    active: Option<(usize, Range<BufferOffset>)>,
}

impl FindHighlights {
    /// Creates a presentation-only highlight for a workspace search result.
    /// It does not create a replaceable query in the pane.
    #[must_use]
    pub fn single(range: Range<BufferOffset>) -> Self {
        if range.is_empty() {
            return Self::default();
        }
        Self {
            ranges: Some(Arc::new(Index::new(vec![range.clone()]))),
            active: Some((0, range)),
        }
    }

    fn index(&self) -> &Index {
        static EMPTY: Index = Index::EMPTY;
        self.ranges.as_deref().unwrap_or(&EMPTY)
    }

    /// The currently selected match, if this snapshot has one.
    #[must_use]
    pub fn active_range(&self) -> Option<&Range<BufferOffset>> {
        self.active.as_ref().map(|(_, hit)| hit)
    }

    /// Paint only the visible matches. Touching ranges with identical emphasis
    /// form one highlight, even for a regex matching every character.
    pub fn paint_ranges(
        &self,
        span: &Range<BufferOffset>,
    ) -> impl Iterator<Item = (Range<BufferOffset>, bool)> {
        let index = self.index();
        let start = index.through(span.start);
        let count = if span.is_empty() {
            0
        } else {
            index.starts_before(span.end).saturating_sub(start)
        };
        let active = self.active.as_ref().map(|(i, _)| *i);
        let mut hits = index.from(start).take(count).enumerate().peekable();
        std::iter::from_fn(move || {
            let (i, mut range) = hits.next()?;
            let selected = Some(start + i) == active;
            if !selected {
                while let Some((_, next)) =
                    hits.next_if(|(i, next)| Some(start + i) != active && next.start == range.end)
                {
                    range.end = next.end;
                }
            }
            Some((range, selected))
        })
    }

    /// Returns only nonempty matches intersecting `span`, in order, along
    /// with whether each one is active. Borrowing individual ranges expands
    /// dense hits once. Use [Self::paint_ranges] to render without that copy.
    pub fn overlapping(
        &self,
        span: &Range<BufferOffset>,
    ) -> impl Iterator<Item = (&Range<BufferOffset>, bool)> {
        let ranges = self.index().slice();
        let start = ranges.partition_point(|m| m.end <= span.start);
        let end = span.end;
        let nonempty = !span.is_empty();
        ranges[start..]
            .iter()
            .take_while(move |m| nonempty && m.start < end)
            .enumerate()
            .map(move |(i, m)| {
                (
                    m,
                    self.active.as_ref().is_some_and(|(n, _)| *n == start + i),
                )
            })
    }
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Compiles `query` according to `options`.
///
/// Plain queries are escaped and get a `\b` boundary only on a side that
/// starts or ends with a word character, since `\b` can never match next to
/// punctuation. Regex queries are wrapped in a group with `\b` on both sides
/// when `whole_word` is set.
fn compile(query: &str, options: FindOptions) -> Result<Regex, FindError> {
    let mut source = String::from(if options.case_sensitive { "" } else { "(?i)" });
    if options.regex {
        if options.whole_word {
            source.push_str(r"\b(?:");
            source.push_str(query);
            source.push_str(r")\b");
        } else {
            source.push_str(query);
        }
    } else {
        if options.whole_word && query.chars().next().is_some_and(is_word_char) {
            source.push_str(r"\b");
        }
        source.push_str(&regex::escape(query));
        if options.whole_word && query.chars().next_back().is_some_and(is_word_char) {
            source.push_str(r"\b");
        }
    }
    Regex::new(&source).map_err(|error| FindError::InvalidPattern(error.to_string()))
}

/// A compiled query that scans a text snapshot, safe to run on any thread.
#[derive(Clone, Debug)]
pub struct FindJob {
    pattern: Option<Regex>,
}

/// A nonempty match in a single logical line, borrowing the text already scanned.
pub struct LineMatch<'a> {
    /// Zero-based row.
    pub row: u32,
    line_start: BufferOffset,
    line: &'a str,
    matched: Range<usize>,
}

impl LineMatch<'_> {
    /// The entire row without its LF or CRLF terminator.
    #[must_use]
    pub fn line(&self) -> &str {
        self.line
    }

    /// UTF-8 byte range relative to the row.
    #[must_use]
    pub fn local_range(&self) -> Range<usize> {
        self.matched.clone()
    }

    /// Absolute UTF-8 byte range in the document.
    #[must_use]
    pub fn range(&self) -> Range<BufferOffset> {
        self.line_start + self.matched.start..self.line_start + self.matched.end
    }
}

impl FindJob {
    /// Returns the matches in `text` in document order, skipping empty ones,
    /// or `None` when `cancelled` turned true before the scan finished (it is
    /// checked between chunks, rows and matches).
    #[must_use]
    pub fn scan(
        &self,
        text: &Rope,
        cancelled: impl Fn() -> bool,
    ) -> Option<Vec<Range<BufferOffset>>> {
        let mut matches = Vec::new();
        self.visit_matches(text, cancelled, |range| {
            matches.push(range);
            true
        })
        .then_some(matches)
    }

    /// Visits nonempty matches in order. Returns `false` when `cancelled`
    /// is set or `visit` stops early, without materializing other matches.
    pub fn visit_matches(
        &self,
        text: &Rope,
        cancelled: impl Fn() -> bool,
        mut visit: impl FnMut(Range<BufferOffset>) -> bool,
    ) -> bool {
        // Do not even seek the first rope chunk for a superseded request.
        !cancelled() && self.visit_line_matches(text.chunks(), cancelled, |hit| visit(hit.range()))
    }

    /// Searches a stream of UTF-8 chunks in order. Complete rows are borrowed.
    /// A row crossing a chunk boundary uses a single reusable scratch buffer.
    /// Returns false if cancelled or if the visitor stops early.
    pub fn visit_line_matches<'a>(
        &self,
        chunks: impl IntoIterator<Item = &'a str>,
        cancelled: impl Fn() -> bool,
        mut visit: impl FnMut(LineMatch<'_>) -> bool,
    ) -> bool {
        let Some(pattern) = &self.pattern else {
            return !cancelled();
        };
        let mut line_start = BufferOffset::ZERO;
        let mut row = 0u32;
        let mut scan = |raw: &str, terminated: bool| {
            if cancelled() {
                return false;
            }
            let line = if terminated {
                raw.strip_suffix('\r').unwrap_or(raw)
            } else {
                raw
            };
            for found in pattern.find_iter(line) {
                if cancelled()
                    || (!found.is_empty()
                        && !visit(LineMatch {
                            row,
                            line_start,
                            line,
                            matched: found.range(),
                        }))
                {
                    return false;
                }
            }
            line_start += raw.len() + usize::from(terminated);
            row = row.saturating_add(1);
            true
        };

        let mut partial = String::new();
        let mut chunks = chunks.into_iter().peekable();
        while let Some(mut chunk) = chunks.next() {
            if cancelled() {
                return false;
            }
            while let Some((fragment, rest)) = chunk.split_once('\n') {
                let raw = if partial.is_empty() {
                    fragment
                } else {
                    partial.push_str(fragment);
                    partial.as_str()
                };
                if !scan(raw, true) {
                    return false;
                }
                partial.clear();
                chunk = rest;
            }
            if partial.is_empty() && chunks.peek().is_none() {
                return scan(chunk, false) && !cancelled();
            }
            partial.push_str(chunk);
        }
        (partial.is_empty() || scan(&partial, false)) && !cancelled()
    }
}

impl FindState {
    /// Creates a state with no query.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the query and options and discards all matches; call
    /// [`FindState::search`] afterwards. An empty query just clears the state.
    /// On error the previous query and matches are kept.
    ///
    /// # Errors
    ///
    /// Returns [`FindError::InvalidPattern`] when a regex query does not
    /// compile.
    pub fn set_query(&mut self, query: &str, options: FindOptions) -> Result<(), FindError> {
        let pattern = if query.is_empty() {
            None
        } else {
            Some(compile(query, options)?)
        };
        self.query = query.to_owned();
        self.options = options;
        self.pattern = pattern;
        self.hits = FindHighlights::default();
        self.searched = None;
        Ok(())
    }

    /// Returns the query.
    #[must_use]
    pub fn query(&self) -> &str {
        &self.query
    }

    /// Returns the options.
    #[must_use]
    pub fn options(&self) -> FindOptions {
        self.options
    }

    /// Compiles `query` and makes it current without touching the matches,
    /// so the previous ones stay visible while the returned job scans a
    /// snapshot. The matches no longer count as searched for any revision
    /// until [`FindState::publish`] installs the new ones. An empty query
    /// clears the state and yields a job that finds nothing. On error the
    /// previous query and matches are kept.
    ///
    /// # Errors
    ///
    /// Returns [`FindError::InvalidPattern`] when a regex query does not
    /// compile.
    pub fn begin_query(&mut self, query: &str, options: FindOptions) -> Result<FindJob, FindError> {
        let pattern = if query.is_empty() {
            None
        } else {
            Some(compile(query, options)?)
        };
        self.query = query.to_owned();
        self.options = options;
        self.pattern.clone_from(&pattern);
        self.searched = None;
        if pattern.is_none() {
            self.hits = FindHighlights::default();
        }
        Ok(FindJob { pattern })
    }

    /// Returns a job scanning for the current query, for a snapshot of a
    /// document that changed since the last search.
    #[must_use]
    pub fn job(&self) -> FindJob {
        FindJob {
            pattern: self.pattern.clone(),
        }
    }

    /// Installs the `matches` a [`FindJob`] found in the text at `revision`
    /// and clears the active match.
    pub fn publish(&mut self, matches: Vec<Range<BufferOffset>>, revision: Revision) {
        self.hits = FindHighlights {
            ranges: (!matches.is_empty()).then(|| Arc::new(Index::new(matches))),
            active: None,
        };
        self.searched = Some(revision);
    }

    /// Recomputes all matches against `text`, which is at `revision`, and
    /// clears the active match. Empty matches are skipped.
    pub fn search(&mut self, text: &Rope, revision: Revision) {
        self.search_cancellable(text, revision, || false);
    }

    /// Build a compact index directly from the scan. Cancellation leaves the
    /// previous index intact and never publishes a partial match count.
    pub fn search_cancellable(
        &mut self,
        text: &Rope,
        revision: Revision,
        cancelled: impl Fn() -> bool,
    ) -> bool {
        let bytes = text.len();
        let mut index = Index::EMPTY;
        if !self.job().visit_matches(text, cancelled, |range| {
            index.push(range, bytes);
            true
        }) {
            return false;
        }
        self.hits = FindHighlights {
            ranges: (index.len() > 0).then(|| Arc::new(index)),
            active: None,
        };
        self.searched = Some(revision);
        true
    }

    /// Returns the revision [`FindState::search`] last ran against, so a
    /// caller can tell whether the matches are stale.
    #[must_use]
    pub fn searched_revision(&self) -> Option<Revision> {
        self.searched
    }

    /// Returns the matches as a contiguous slice. For dense results this
    /// materializes the full list once. Use [Self::match_count] or
    /// [Self::match_at] to inspect the compact index directly.
    #[must_use]
    pub fn matches(&self) -> &[Range<BufferOffset>] {
        self.hits.index().slice()
    }

    /// Number of nonempty matches in this revision.
    #[must_use]
    pub fn match_count(&self) -> usize {
        self.hits.index().len()
    }

    /// The zero-based match in document order.
    #[must_use]
    pub fn match_at(&self, index: usize) -> Option<Range<BufferOffset>> {
        self.hits.index().get(index)
    }

    /// A snapshot for rendering only when the current query has completed for `revision`.
    #[must_use]
    pub fn highlights(&self, revision: Revision) -> FindHighlights {
        if self.searched == Some(revision) {
            self.hits.clone()
        } else {
            FindHighlights::default()
        }
    }

    /// Returns the index of the active match.
    #[must_use]
    pub fn active(&self) -> Option<usize> {
        self.hits.active.as_ref().map(|(i, _)| *i)
    }

    /// Activates the first match starting at or after `from`, wrapping to the
    /// first match of the document, and returns its range.
    pub fn select_next(&mut self, from: BufferOffset) -> Option<Range<BufferOffset>> {
        let after = self.hits.index().starts_before(from);
        let index = if after < self.match_count() { after } else { 0 };
        self.activate(index)
    }

    /// Activates the last match ending at or before `from`, wrapping to the
    /// last match of the document, and returns its range.
    pub fn select_previous(&mut self, from: BufferOffset) -> Option<Range<BufferOffset>> {
        let before = self.hits.index().through(from);
        let index = before
            .checked_sub(1)
            .or_else(|| self.match_count().checked_sub(1))?;
        self.activate(index)
    }

    /// Marks a hit active only when the editor selection exactly covers it.
    /// Moving the caret away therefore disarms a pending single replacement.
    pub fn sync_selection(&mut self, range: &Range<BufferOffset>) {
        let index = self.hits.index().starts_before(range.start);
        self.hits.active = (!range.is_empty() && self.match_at(index).as_ref() == Some(range))
            .then(|| (index, range.clone()));
    }

    fn activate(&mut self, index: usize) -> Option<Range<BufferOffset>> {
        let range = self.match_at(index)?;
        self.hits.active = Some((index, range.clone()));
        Some(range)
    }

    /// Builds a transaction replacing the active match, or `None` when there
    /// is none or the match no longer reproduces against `text`. See
    /// [`FindState::replace_all`] for how `replacement` is read.
    #[must_use]
    pub fn replace_active(&self, text: &Rope, replacement: &str) -> Option<Transaction> {
        let range = self.hits.active_range()?;
        let (line, content) = row_containing(text, range)?;
        let edit = self.edit_for(range, &line, &content, replacement)?;
        Some(Transaction::new(vec![edit]))
    }

    /// Builds ONE transaction (a single undo step) replacing every match, or
    /// `None` when there is nothing to replace.
    ///
    /// In regex mode `replacement` may reference captures (`$1`, `${name}`)
    /// as described by [`regex::Captures::expand`]; in literal mode it is
    /// inserted verbatim. In both modes a stored match is replaced only if it
    /// is still valid for `text` and the search matcher, run on the match's
    /// row, reproduces exactly that range; every other (stale) match is left
    /// out, so a text change since the search can never corrupt unrelated
    /// bytes.
    #[must_use]
    pub fn replace_all(&self, text: &Rope, replacement: &str) -> Option<Transaction> {
        let mut edits = Vec::new();
        // Matches are in ascending order, so one row is sliced once and reused
        // for all consecutive matches on it.
        let mut row: Option<(Range<BufferOffset>, Cow<'_, str>)> = None;
        for range in self.hits.index().from(0) {
            let cached = row
                .as_ref()
                .is_some_and(|(line, _)| line.start <= range.start && range.end <= line.end);
            if !cached {
                row = row_containing(text, &range);
            }
            let Some((line, content)) = &row else {
                continue;
            };
            edits.extend(self.edit_for(&range, line, content, replacement));
        }
        if edits.is_empty() {
            return None;
        }
        Some(Transaction::new(edits).with_undo_policy(UndoPolicy::Boundary))
    }

    /// Builds the edit replacing `range`, or `None` when the search matcher
    /// does not reproduce exactly `range` inside its row (`line`, whose text
    /// is `content`). Matching again inside the row keeps `\b` and anchors
    /// correct and yields the captures to expand in regex mode.
    fn edit_for(
        &self,
        range: &Range<BufferOffset>,
        line: &Range<BufferOffset>,
        content: &str,
        replacement: &str,
    ) -> Option<TextEdit> {
        let pattern = self.pattern.as_ref()?;
        if range.start < line.start || range.end > line.end {
            return None;
        }
        let local = range.start.bytes_since(line.start);
        let captures = pattern.captures_at(content, local)?;
        let whole = captures.get(0)?;
        if line.start + whole.start() != range.start || line.start + whole.end() != range.end {
            return None;
        }
        if !self.options.regex {
            return Some(TextEdit::replace(range.clone(), replacement));
        }
        let mut expanded = String::new();
        captures.expand(replacement, &mut expanded);
        Some(TextEdit::replace(range.clone(), expanded))
    }
}

/// Returns the row containing the start of `range` and its text, or `None`
/// when `range` is not a valid range of `text`.
fn row_containing<'t>(
    text: &'t Rope,
    range: &Range<BufferOffset>,
) -> Option<(Range<BufferOffset>, Cow<'t, str>)> {
    text.check_range(range).ok()?;
    let line = text.line_range(text.offset_to_point(range.start).row)?;
    let content = text.slice(line.clone());
    Some((line, content))
}
