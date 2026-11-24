//! Find and replace over raw buffer text (docs §10.1).
//!
//! This searches the text exactly as stored; it never parses Markdown. The
//! search runs row by row, so the document is never copied into one `String`
//! and a match never spans a line break in this version.

use std::ops::Range;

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
    matches: Vec<Range<BufferOffset>>,
    active: Option<usize>,
    searched: Option<Revision>,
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
        self.matches.clear();
        self.active = None;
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

    /// Recomputes all matches against `text`, which is at `revision`, and
    /// clears the active match. Empty matches are skipped.
    pub fn search(&mut self, text: &Rope, revision: Revision) {
        self.matches.clear();
        self.active = None;
        self.searched = Some(revision);
        let Some(pattern) = &self.pattern else {
            return;
        };
        let rows = u32::try_from(text.line_count()).unwrap_or(u32::MAX);
        for row in 0..rows {
            let Some(line) = text.line_range(row) else {
                break;
            };
            let content = text.slice(line.clone());
            self.matches.extend(
                pattern
                    .find_iter(&content)
                    .filter(|found| !found.is_empty())
                    .map(|found| line.start + found.start()..line.start + found.end()),
            );
        }
    }

    /// Returns the revision [`FindState::search`] last ran against, so a
    /// caller can tell whether the matches are stale.
    #[must_use]
    pub fn searched_revision(&self) -> Option<Revision> {
        self.searched
    }

    /// Returns the matches in document order.
    #[must_use]
    pub fn matches(&self) -> &[Range<BufferOffset>] {
        &self.matches
    }

    /// Returns the index of the active match.
    #[must_use]
    pub fn active(&self) -> Option<usize> {
        self.active
    }

    /// Activates the first match starting at or after `from`, wrapping to the
    /// first match of the document, and returns its range.
    pub fn select_next(&mut self, from: BufferOffset) -> Option<Range<BufferOffset>> {
        let after = self.matches.partition_point(|m| m.start < from);
        let index = if after < self.matches.len() { after } else { 0 };
        self.activate(index)
    }

    /// Activates the last match ending at or before `from`, wrapping to the
    /// last match of the document, and returns its range.
    pub fn select_previous(&mut self, from: BufferOffset) -> Option<Range<BufferOffset>> {
        let before = self.matches.partition_point(|m| m.end <= from);
        let index = before
            .checked_sub(1)
            .or_else(|| self.matches.len().checked_sub(1))?;
        self.activate(index)
    }

    fn activate(&mut self, index: usize) -> Option<Range<BufferOffset>> {
        let range = self.matches.get(index)?.clone();
        self.active = Some(index);
        Some(range)
    }

    /// Builds a transaction replacing the active match, or `None` when there
    /// is none. See [`FindState::replace_all`] for how `replacement` is read.
    #[must_use]
    pub fn replace_active(&self, text: &Rope, replacement: &str) -> Option<Transaction> {
        let range = self.matches.get(self.active?)?;
        let edit = self.edit_for(text, range, replacement)?;
        Some(Transaction::new(vec![edit]))
    }

    /// Builds ONE transaction (a single undo step) replacing every match, or
    /// `None` when there are no matches.
    ///
    /// In regex mode `replacement` may reference captures (`$1`, `${name}`)
    /// as described by [`regex::Captures::expand`]; otherwise it is literal.
    /// A match that no longer reproduces against `text` (the text changed
    /// since the search) is left out.
    #[must_use]
    pub fn replace_all(&self, text: &Rope, replacement: &str) -> Option<Transaction> {
        let edits: Vec<TextEdit> = self
            .matches
            .iter()
            .filter_map(|range| self.edit_for(text, range, replacement))
            .collect();
        if edits.is_empty() {
            return None;
        }
        Some(Transaction::new(edits).with_undo_policy(UndoPolicy::Boundary))
    }

    /// Builds the edit replacing `range`, expanding capture references in
    /// regex mode by matching again inside the match's own row, which keeps
    /// `\b` and anchors correct.
    fn edit_for(
        &self,
        text: &Rope,
        range: &Range<BufferOffset>,
        replacement: &str,
    ) -> Option<TextEdit> {
        if !self.options.regex {
            return Some(TextEdit::replace(range.clone(), replacement));
        }
        let pattern = self.pattern.as_ref()?;
        let row = text.offset_to_point(range.start).row;
        let line = text.line_range(row)?;
        let content = text.slice(line.clone());
        let local = range.start.bytes_since(line.start);
        let captures = pattern.captures_at(&content, local)?;
        let whole = captures.get(0)?;
        if line.start + whole.start() != range.start || line.start + whole.end() != range.end {
            return None;
        }
        let mut expanded = String::new();
        captures.expand(replacement, &mut expanded);
        Some(TextEdit::replace(range.clone(), expanded))
    }
}
