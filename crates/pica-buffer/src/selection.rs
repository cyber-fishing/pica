//! Selections in buffer coordinates.

use std::ops::Range;

use serde::{Deserialize, Serialize};

use crate::anchor::{transform_offset, transform_offset_spans};
use crate::bias::Bias;
use crate::coords::BufferOffset;
use crate::edit::{EditSpan, InputEdit, TextEdit};
use crate::error::RangeError;
use crate::rope::Rope;

/// A selected range with a direction: `anchor` stays put while `head` (the
/// caret) moves. An empty selection is a plain caret.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub struct Selection {
    /// The end that stays fixed while extending the selection.
    pub anchor: BufferOffset,
    /// The end that moves; this is where the caret is drawn.
    pub head: BufferOffset,
}

impl Selection {
    /// Creates a selection from `anchor` to `head`.
    #[must_use]
    pub const fn new(anchor: BufferOffset, head: BufferOffset) -> Self {
        Self { anchor, head }
    }

    /// Creates an empty selection (a caret) at `offset`.
    #[must_use]
    pub const fn caret(offset: BufferOffset) -> Self {
        Self::new(offset, offset)
    }

    /// Returns the smaller end.
    #[must_use]
    pub fn start(&self) -> BufferOffset {
        self.anchor.min(self.head)
    }

    /// Returns the larger end.
    #[must_use]
    pub fn end(&self) -> BufferOffset {
        self.anchor.max(self.head)
    }

    /// Returns the selected range, ordered.
    #[must_use]
    pub fn range(&self) -> Range<BufferOffset> {
        self.start()..self.end()
    }

    /// Returns `true` for a caret.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }

    /// Returns `true` when the head is before the anchor.
    #[must_use]
    pub fn is_reversed(&self) -> bool {
        self.head < self.anchor
    }

    /// Maps the selection through `edits` (see [`transform_offset`]).
    ///
    /// A caret sticks after text inserted at it ([`Bias::Right`]). A
    /// non-empty selection maps its start with `Right` and its end with
    /// `Left`, so it does not grow when text is inserted exactly at its edges
    /// and keeps its extent when an edit replaces text that ends or starts at
    /// one of its edges. If it lay entirely inside one replaced range it
    /// collapses to a caret after the replacement. The direction is
    /// preserved.
    #[must_use]
    pub fn transform(&self, edits: &[TextEdit]) -> Self {
        self.transform_with(|offset, bias| transform_offset(offset, bias, edits))
    }

    /// Maps the selection through the change `edit`, with the same rules as
    /// [`Selection::transform`].
    #[must_use]
    pub fn transform_input_edit(&self, edit: InputEdit) -> Self {
        self.transform_with(|offset, bias| edit.transform_offset(offset, bias))
    }

    /// Maps the selection through `spans`, with the same rules as
    /// [`Selection::transform`].
    #[must_use]
    pub fn transform_spans(&self, spans: &[EditSpan]) -> Self {
        self.transform_with(|offset, bias| transform_offset_spans(offset, bias, spans))
    }

    /// Applies the selection mapping rules with `map` resolving each offset
    /// for a bias.
    fn transform_with(&self, map: impl Fn(BufferOffset, Bias) -> BufferOffset) -> Self {
        let (start, end) = if self.is_empty() {
            let caret = map(self.head, Bias::Right);
            (caret, caret)
        } else {
            let start = map(self.start(), Bias::Right);
            let end = map(self.end(), Bias::Left);
            (start, end.max(start))
        };
        self.with_ends(start, end)
    }

    /// Checks that both ends are valid offsets of `text`.
    ///
    /// # Errors
    ///
    /// Returns the [`RangeError`] of the first invalid end.
    pub fn check(&self, text: &Rope) -> Result<(), RangeError> {
        text.check_offset(self.anchor)?;
        text.check_offset(self.head)
    }

    /// Returns a selection over `start..end` with this selection's direction.
    fn with_ends(&self, start: BufferOffset, end: BufferOffset) -> Self {
        if self.is_reversed() {
            Self::new(end, start)
        } else {
            Self::new(start, end)
        }
    }

    /// Returns `true` when `next`, which starts at or after `self`, must be
    /// merged into `self`: they overlap, or they touch and one is a caret.
    fn merges_with(&self, next: &Self) -> bool {
        next.start() < self.end()
            || (next.start() == self.end() && (self.is_empty() || next.is_empty()))
    }
}

/// A non-empty set of selections, sorted by start, with overlapping ones
/// merged, and one of them marked primary.
///
/// The set is deliberately not deserialisable: every value is built through
/// [`SelectionSet::new`], which establishes the invariants.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SelectionSet {
    selections: Vec<Selection>,
    primary: usize,
}

impl SelectionSet {
    /// Creates a set holding one selection.
    #[must_use]
    pub fn single(selection: Selection) -> Self {
        Self {
            selections: vec![selection],
            primary: 0,
        }
    }

    /// Creates a set holding one caret at `offset`.
    #[must_use]
    pub fn caret(offset: BufferOffset) -> Self {
        Self::single(Selection::caret(offset))
    }

    /// Creates a normalised set from a primary selection and any others.
    ///
    /// Selections are sorted; overlapping ones (and a caret touching another
    /// selection) are merged into one covering both. A merged selection
    /// takes the direction of the primary selection if it is involved, and of
    /// the earliest selection otherwise. The primary selection is the one
    /// that contains `primary` after merging.
    #[must_use]
    pub fn new(primary: Selection, others: impl IntoIterator<Item = Selection>) -> Self {
        let mut entries: Vec<(Selection, bool)> = others
            .into_iter()
            .map(|selection| (selection, false))
            .chain([(primary, true)])
            .collect();
        entries.sort_by_key(|(selection, is_primary)| {
            (selection.start(), selection.end(), !is_primary)
        });

        let mut selections: Vec<Selection> = Vec::with_capacity(entries.len());
        let mut primary_index = 0;
        let mut last_is_primary = false;
        for (selection, is_primary) in entries {
            match selections.last_mut() {
                Some(last) if last.merges_with(&selection) => {
                    let direction = if is_primary && !last_is_primary {
                        selection
                    } else {
                        *last
                    };
                    *last = direction.with_ends(last.start(), last.end().max(selection.end()));
                    last_is_primary |= is_primary;
                }
                _ => {
                    selections.push(selection);
                    last_is_primary = is_primary;
                }
            }
            if is_primary {
                primary_index = selections.len() - 1;
            }
        }
        Self {
            selections,
            primary: primary_index,
        }
    }

    /// Returns the selections in order.
    #[must_use]
    pub fn selections(&self) -> &[Selection] {
        &self.selections
    }

    /// Returns the primary selection.
    #[must_use]
    pub fn primary(&self) -> Selection {
        // `primary` always indexes `selections`, which is never empty; the
        // default is unreachable.
        self.selections
            .get(self.primary)
            .copied()
            .unwrap_or_default()
    }

    /// Returns the position of the primary selection in
    /// [`SelectionSet::selections`].
    #[must_use]
    pub fn primary_index(&self) -> usize {
        self.primary
    }

    /// Iterates over the selections in order.
    pub fn iter(&self) -> impl Iterator<Item = &Selection> {
        self.selections.iter()
    }

    /// Maps every selection through `edits` (see [`Selection::transform`])
    /// and re-normalises the set.
    #[must_use]
    pub fn transform(&self, edits: &[TextEdit]) -> Self {
        self.map(|selection| selection.transform(edits))
    }

    /// Maps every selection through the change `edit` (see
    /// [`Selection::transform_input_edit`]) and re-normalises the set.
    #[must_use]
    pub fn transform_input_edit(&self, edit: InputEdit) -> Self {
        self.map(|selection| selection.transform_input_edit(edit))
    }

    /// Maps every selection through `spans` (see [`Selection::transform_spans`])
    /// and re-normalises the set.
    #[must_use]
    pub fn transform_spans(&self, spans: &[EditSpan]) -> Self {
        self.map(|selection| selection.transform_spans(spans))
    }

    /// Maps the selections through all logical edits of a bulk replacement.
    #[must_use]
    pub fn transform_bulk(&self, positions: &crate::BulkPositions) -> Self {
        self.map(|selection| selection.transform_with(|at, bias| positions.transform(at, bias)))
    }

    /// Clamps every selection end to `text` and moves it to a character
    /// boundary with [`Bias::Left`], then re-normalises the set. Useful after
    /// switching to an unrelated text, such as an undo snapshot.
    #[must_use]
    pub fn clip(&self, text: &Rope) -> Self {
        self.map(|selection| {
            Selection::new(
                text.clip_offset(selection.anchor, Bias::Left),
                text.clip_offset(selection.head, Bias::Left),
            )
        })
    }

    /// Checks that every selection end is a valid offset of `text`.
    ///
    /// # Errors
    ///
    /// Returns the [`RangeError`] of the first invalid end.
    pub fn check(&self, text: &Rope) -> Result<(), RangeError> {
        self.selections
            .iter()
            .try_for_each(|selection| selection.check(text))
    }

    fn map(&self, mut f: impl FnMut(&Selection) -> Selection) -> Self {
        let primary = f(&self.primary());
        let others = self
            .selections
            .iter()
            .enumerate()
            .filter(|&(index, _)| index != self.primary)
            .map(|(_, selection)| f(selection));
        Self::new(primary, others)
    }
}

impl Default for SelectionSet {
    /// A caret at the start of the buffer.
    fn default() -> Self {
        Self::caret(BufferOffset::ZERO)
    }
}
