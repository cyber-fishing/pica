//! Streaming, row-validated replacements with an optional output budget.

use std::borrow::Cow;
use std::ops::Range;

use pica_buffer::{
    BufferOffset, BulkEdit, BulkEditBuilder, EditError, Rope, TextEdit, TextSource, Transaction,
};
use regex::{CaptureLocations, Regex};

use super::FindState;

/// Which nonempty matches to replace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplaceScope {
    /// Only the currently selected match.
    Active,
    /// Every match in document order.
    All,
}

/// The whole operation failed before anything could be committed.
#[derive(Debug, thiserror::Error)]
pub enum ReplaceError {
    /// The caller cancelled before the batch could be published.
    #[error("replacement cancelled")]
    Cancelled,
    /// The expanded replacements exceed the caller's output budget.
    #[error("replacement output too large")]
    TooLarge,
    /// The edits no longer form a valid batch.
    #[error(transparent)]
    Invalid(#[from] EditError),
}

impl FindState {
    /// Replaces only the active match, following [`Self::replace_all`].
    #[must_use]
    pub fn replace_active(&self, text: &Rope, replacement: &str) -> Option<Transaction> {
        self.transaction(text, replacement, ReplaceScope::Active)
    }

    /// Returns one edit per changed match as one undoable transaction.
    /// For dense batches prefer [`Self::replace_batch`].
    ///
    /// Regex replacements expand captures like [`regex::Captures::expand`].
    /// Literal replacements are verbatim. Each match is revalidated against
    /// its full row to preserve anchors, word boundaries and stale-range safety.
    #[must_use]
    pub fn replace_all(&self, text: &Rope, replacement: &str) -> Option<Transaction> {
        self.transaction(text, replacement, ReplaceScope::All)
    }

    fn transaction(
        &self,
        text: &Rope,
        replacement: &str,
        scope: ReplaceScope,
    ) -> Option<Transaction> {
        let mut edits = Vec::new();
        self.visit(
            text,
            replacement,
            scope,
            usize::MAX,
            || false,
            |range, value| {
                edits.push(TextEdit::replace(range, value));
                Ok(())
            },
        )
        .ok()?;
        (!edits.is_empty()).then(|| Transaction::new(edits))
    }

    /// Prepares a single compact replacement for [`crate::DocumentSession::commit_bulk`].
    /// Preserves exact logical positions even across adjacent matches.
    /// Returns `None` if no match changes the current text.
    ///
    /// # Errors
    ///
    /// Returns [`ReplaceError::TooLarge`] if the total replacement bytes would
    /// exceed `limit`, or [`ReplaceError::Invalid`] for inconsistent coordinates.
    /// No partial batch is returned.
    pub fn replace_batch(
        &self,
        text: &Rope,
        replacement: &str,
        scope: ReplaceScope,
        limit: usize,
    ) -> Result<Option<BulkEdit>, ReplaceError> {
        self.replace_batch_cancellable(text, replacement, scope, limit, || false)
    }

    /// Like [`Self::replace_batch`] with cancellation for worker threads.
    ///
    /// # Errors
    ///
    /// Also returns [`ReplaceError::Cancelled`] when the job is obsolete.
    pub fn replace_batch_cancellable(
        &self,
        text: &Rope,
        replacement: &str,
        scope: ReplaceScope,
        limit: usize,
        cancelled: impl Fn() -> bool,
    ) -> Result<Option<BulkEdit>, ReplaceError> {
        let mut batch = BulkEditBuilder::new(text);
        self.visit(
            text,
            replacement,
            scope,
            limit,
            &cancelled,
            |range, value| batch.push(range, value),
        )?;
        if cancelled() {
            return Err(ReplaceError::Cancelled);
        }
        Ok(batch.finish()?)
    }

    fn visit(
        &self,
        text: &Rope,
        replacement: &str,
        scope: ReplaceScope,
        mut remaining: usize,
        cancelled: impl Fn() -> bool,
        mut write: impl FnMut(Range<BufferOffset>, &str) -> Result<(), EditError>,
    ) -> Result<(), ReplaceError> {
        if cancelled() {
            return Err(ReplaceError::Cancelled);
        }
        let Some(pattern) = &self.pattern else {
            return Ok(());
        };
        let mut expansion = (self.options.regex && replacement.contains('$'))
            .then(|| Expansion::new(pattern, replacement));
        let mut row: Option<(Range<BufferOffset>, Cow<'_, str>)> = None;
        let mut replace = |range: Range<BufferOffset>| {
            if !row
                .as_ref()
                .is_some_and(|(line, _)| line.start <= range.start && range.end <= line.end)
            {
                row = row_containing(text, &range);
            }
            let Some((line, content)) = &row else {
                return Ok(());
            };
            if range.start < line.start || range.end > line.end {
                return Ok(());
            }
            let local = range.start.bytes_since(line.start);
            let found = match &mut expansion {
                Some(exp) => pattern.captures_read_at(&mut exp.locations, content, local),
                None => pattern.find_at(content, local),
            };
            if !found.is_some_and(|m| m.start() == local && line.start + m.end() == range.end) {
                return Ok(());
            }
            let value = match &mut expansion {
                Some(exp) => exp.expand(content, remaining)?,
                None => replacement,
            };
            remaining = remaining
                .checked_sub(value.len())
                .ok_or(ReplaceError::TooLarge)?;
            // Identical replacements must not dirty the document, push undo
            // entries or collapse a peer's selection inside an unchanged hit.
            if content.get(local..range.end.bytes_since(line.start)) != Some(value) {
                write(range, value)?;
            }
            Ok::<_, ReplaceError>(())
        };
        match scope {
            ReplaceScope::Active => {
                if let Some(range) = self.hits.active_range() {
                    replace(range.clone())?;
                }
            }
            ReplaceScope::All => {
                for (i, range) in self.hits.index().from(0).enumerate() {
                    if i.is_multiple_of(256) && cancelled() {
                        return Err(ReplaceError::Cancelled);
                    }
                    replace(range)?;
                }
            }
        }
        Ok(())
    }
}

// Compile the same replacement language used by regex once per batch.
// Interleaved groups are (literal byte offset, capture index). Reusing
// locations and output avoids per-hit allocations. Check sizes before
// copying so even one reference to a very long row stays bounded.
struct Expansion {
    literals: String,
    groups: Vec<(usize, usize)>,
    locations: CaptureLocations,
    output: String,
}

impl Expansion {
    fn new(pattern: &Regex, replacement: &str) -> Self {
        let mut literals = String::new();
        let mut groups = Vec::new();
        regex_automata::util::interpolate::string(
            replacement,
            |group, dst| {
                if group < pattern.captures_len() {
                    groups.push((dst.len(), group));
                }
            },
            |name| pattern.capture_names().position(|n| n == Some(name)),
            &mut literals,
        );
        Self {
            literals,
            groups,
            locations: pattern.capture_locations(),
            output: String::new(),
        }
    }

    fn expand(&mut self, content: &str, remaining: usize) -> Result<&str, ReplaceError> {
        let mut room = remaining
            .checked_sub(self.literals.len())
            .ok_or(ReplaceError::TooLarge)?;
        self.output.clear();
        let mut start = 0;
        for &(end, group) in &self.groups {
            self.output.push_str(&self.literals[start..end]);
            start = end;
            if let Some((a, b)) = self.locations.get(group) {
                room = room.checked_sub(b - a).ok_or(ReplaceError::TooLarge)?;
                self.output.push_str(&content[a..b]);
            }
        }
        self.output.push_str(&self.literals[start..]);
        Ok(&self.output)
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
