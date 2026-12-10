//! The display map: an immutable projection of buffer text onto display text
//! for one pane (docs §6).
//!
//! Some buffer ranges are *folds*: they are shown as `display_len` display
//! bytes instead of their buffer bytes, where `0` hides them. Everything
//! outside folds maps one to one. In `LiveWysiwyg` mode the folds are the
//! Markdown syntax (heading markers, emphasis delimiters, link targets, ...)
//! of every block the caret is not touching, except container markers (quote,
//! list, task checkbox and continuation prefix), which are always folded
//! because the canvas draws bullets, checkboxes and quote bars from
//! structure; `RawSource` has none.
//!
//! Internally the map is a [`SumTree`] with one entry per top-level block.
//! Each entry keeps its folds relative to the block start behind an `Arc`, so
//! a block an edit did not touch is reused as is, and both mapping directions
//! cost O(log N) in the number of blocks plus O(log K) in the folds of one
//! block.
//!
//! # Eager reference implementation
//!
//! [`DisplayMap::build`] projects **every** top-level block, resolving the
//! inline content of each one. It is the reference the tests, the benchmarks
//! and the memory baseline compare against, and it has no production caller:
//! the desktop editor, the outline and the folder previews all use the lazy
//! [`ViewportProjection`], which resolves only the blocks that are queried
//! (see `docs/markdown-frontend.zh-CN.md` §5.3). Numbers measured through
//! this API therefore describe the reference, not the path a user takes.

mod block;
mod candidates;
mod coords;
mod error;
mod movement;
mod reveal;
mod rules;
#[cfg(test)]
mod tests;
mod update;
mod viewport;

use std::fmt;
use std::ops::Range;
use std::sync::Arc;

use pica_buffer::sum_tree::{Cursor, SumTree};
use pica_buffer::{Bias, BufferOffset, Rope};
use pica_markdown::{SyntaxId, SyntaxTree};

use block::{BlockEntry, BytesDim, DisplayDim, FoldList, Totals};
pub use coords::{DisplayOffset, DisplayPoint};
pub use error::DisplayMapError;
pub use movement::{Direction, caret_step};
use reveal::RevealSet;
pub use viewport::{FoldSource, ViewportProjection};

use crate::ProjectionPolicy;

/// What a fold hides. Only informs how a UI draws or edits the fold's
/// neighbourhood; mapping treats every kind alike.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FoldKind {
    /// A heading, quote, list, task or continuation-line marker.
    BlockMarker,
    /// An emphasis, strong, strikethrough, super/subscript or code span
    /// delimiter.
    InlineDelimiter,
    /// The brackets and target of a link or image around its text.
    LinkTarget,
    /// An opening or closing code fence line.
    CodeFence,
    /// The backslash of an escape.
    Escape,
}

/// A buffer range shown as `display_len` display bytes instead.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fold {
    /// The folded buffer range; never empty.
    pub range: Range<BufferOffset>,
    /// How many display bytes replace the range; `0` hides it.
    pub display_len: usize,
    /// What the fold hides.
    pub kind: FoldKind,
}

/// An immutable projection of buffer text into display text. Cloning is O(1).
#[derive(Clone)]
pub struct DisplayMap {
    policy: ProjectionPolicy,
    buffer_len: usize,
    reference_epoch: u64,
    /// The tree the blocks were computed from, `None` for hand-made maps.
    syntax_id: Option<SyntaxId>,
    /// The reveal ranges the folds were computed under.
    reveal: RevealSet,
    tree: SumTree<BlockEntry>,
}

impl fmt::Debug for DisplayMap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DisplayMap")
            .field("policy", &self.policy)
            .field("buffer_len", &self.buffer_len)
            .field("display_len", &self.display_len())
            .field("fold_count", &self.fold_count())
            .finish()
    }
}

impl DisplayMap {
    /// Builds the projection of `text` under `policy`, visiting every
    /// top-level block and resolving the inline content of each one.
    ///
    /// This is the eager reference implementation; see the module
    /// documentation. Production code uses [`ViewportProjection`], which
    /// resolves only the blocks a view queries.
    ///
    /// `reveal` are buffer ranges (selections, the IME marked range) whose
    /// syntax must stay visible: a fold is dropped when a reveal range
    /// intersects or touches the syntax node it belongs to (both ends
    /// inclusive). Quote, list, task and continuation-line markers have no
    /// owner node and are never revealed: they stay folded whatever `reveal`
    /// holds.
    ///
    /// `previous` is an earlier map of the same pane. When `syntax` descends
    /// from the tree `previous` was built from, the new map splices replaced
    /// and reveal-affected blocks into `previous`. A reference-index change
    /// additionally checks exact per-block reference snapshots, so unrelated
    /// blocks stay shared. A different policy or an old lineage recomputes
    /// every block.
    ///
    /// `syntax` must be the tree of `text`; when their lengths disagree the
    /// result is the identity map rather than folds at wrong places.
    #[must_use]
    pub fn build(
        text: &Rope,
        syntax: &SyntaxTree,
        policy: ProjectionPolicy,
        reveal: &[Range<BufferOffset>],
        previous: Option<&Self>,
    ) -> Self {
        let buffer_len = text.len();
        if !policy.is_rendered() || syntax.green().text_len() as usize != buffer_len {
            return Self::identity(policy, buffer_len);
        }
        let effective_reveal = if policy.is_read_only() { &[] } else { reveal };
        let reveal = RevealSet::new(effective_reveal);
        previous
            .filter(|prev| prev.policy == policy)
            .and_then(|previous| previous.spliced(text, syntax, &reveal))
            .unwrap_or_else(|| Self::fresh(text, syntax, policy, reveal))
    }

    /// Builds a map from explicit folds, for tests and future widgets.
    ///
    /// The folds must be sorted by start, non-empty, non-overlapping (touching
    /// is fine) and end within `buffer_len`.
    ///
    /// # Errors
    ///
    /// Returns the first violated rule as a [`DisplayMapError`].
    pub fn from_folds(buffer_len: usize, folds: Vec<Fold>) -> Result<Self, DisplayMapError> {
        let mut previous: Option<(usize, usize)> = None;
        for (index, fold) in folds.iter().enumerate() {
            let (start, end) = (fold.range.start.get(), fold.range.end.get());
            if start >= end {
                return Err(DisplayMapError::EmptyFold { index });
            }
            if end > buffer_len {
                return Err(DisplayMapError::OutOfRange {
                    index,
                    end,
                    buffer_len,
                });
            }
            if let Some((previous_start, previous_end)) = previous {
                if start < previous_start {
                    return Err(DisplayMapError::Unsorted { index });
                }
                if start < previous_end {
                    return Err(DisplayMapError::Overlap { index });
                }
            }
            previous = Some((start, end));
        }
        let list = FoldList::new(folds.iter().map(|fold| {
            (
                fold.range.start.get()..fold.range.end.get(),
                fold.display_len,
                fold.kind,
            )
        }));
        Ok(Self {
            policy: ProjectionPolicy::LiveWysiwyg,
            buffer_len,
            reference_epoch: 0,
            syntax_id: None,
            reveal: RevealSet::default(),
            tree: Self::single_block(buffer_len, Arc::new(list)),
        })
    }

    /// A map without folds.
    fn identity(policy: ProjectionPolicy, buffer_len: usize) -> Self {
        Self {
            policy,
            buffer_len,
            reference_epoch: 0,
            syntax_id: None,
            reveal: RevealSet::default(),
            tree: Self::single_block(buffer_len, Arc::new(FoldList::default())),
        }
    }

    fn single_block(buffer_len: usize, folds: Arc<FoldList>) -> SumTree<BlockEntry> {
        if buffer_len == 0 {
            SumTree::new()
        } else {
            SumTree::from_item(BlockEntry::new(buffer_len, folds, None))
        }
    }

    /// The projection policy the map was built with.
    #[must_use]
    pub fn policy(&self) -> ProjectionPolicy {
        self.policy
    }

    /// The length of the buffer text in bytes.
    #[must_use]
    pub fn buffer_len(&self) -> usize {
        self.buffer_len
    }

    /// The length of the display text in bytes.
    #[must_use]
    pub fn display_len(&self) -> usize {
        self.tree.extent::<Totals>().display
    }

    /// The number of folds.
    #[must_use]
    pub fn fold_count(&self) -> usize {
        self.tree.summary().folds
    }

    /// Maps a buffer offset to a display offset. Out-of-range offsets clamp.
    ///
    /// Outside folds the mapping is one to one. An offset strictly inside a
    /// fold maps to the fold's display start with [`Bias::Left`] and to its
    /// display end with [`Bias::Right`]. O(log N + log K).
    #[must_use]
    pub fn to_display(&self, offset: BufferOffset, bias: Bias) -> DisplayOffset {
        let offset = offset.get().min(self.buffer_len);
        let mut cursor = self.tree.cursor();
        cursor.seek(&BytesDim(offset), Bias::Right);
        let display = match cursor.item() {
            Some(block) => {
                let start = cursor.start();
                start.display.saturating_add(
                    block
                        .folds
                        .to_display(offset.saturating_sub(start.bytes), bias),
                )
            }
            None => self.display_len(),
        };
        DisplayOffset::new(display)
    }

    /// Maps a display offset to a buffer offset. Out-of-range offsets clamp.
    ///
    /// Where several buffer offsets show at one display offset (the edges of
    /// hidden folds and everything inside them), [`Bias::Left`] picks the
    /// first and [`Bias::Right`] the last. O(log N + log K).
    #[must_use]
    pub fn to_buffer(&self, offset: DisplayOffset, bias: Bias) -> BufferOffset {
        let display = offset.get().min(self.display_len());
        let mut cursor = self.tree.cursor();
        cursor.seek(&DisplayDim(display), bias);
        let buffer = match cursor.item() {
            Some(block) => {
                let start = cursor.start();
                let local = block
                    .folds
                    .to_buffer(display.saturating_sub(start.display), bias)
                    .min(block.len);
                start.bytes.saturating_add(local)
            }
            None => self.buffer_len,
        };
        BufferOffset::new(buffer)
    }

    /// Maps a buffer range to the display range that covers it: the start
    /// with [`Bias::Left`] and the end with [`Bias::Right`], so a fold the
    /// range cuts into is included whole.
    #[must_use]
    pub fn buffer_range_to_display_range(
        &self,
        range: &Range<BufferOffset>,
    ) -> Range<DisplayOffset> {
        self.to_display(range.start, Bias::Left)..self.to_display(range.end, Bias::Right)
    }

    /// Returns the fold whose range strictly contains `offset` or starts at
    /// it. The fold is returned by value because blocks store their folds
    /// relative to the block start.
    #[must_use]
    pub fn fold_at(&self, offset: BufferOffset) -> Option<Fold> {
        let offset = offset.get();
        let mut cursor = self.tree.cursor();
        cursor.seek(&BytesDim(offset), Bias::Right);
        let block = cursor.item()?;
        let base = cursor.start().bytes;
        block
            .folds
            .fold_at(offset.saturating_sub(base))
            .map(|fold| fold.to_fold(base))
    }

    /// Iterates, in order and with absolute ranges, over the folds that
    /// intersect `range`. For an empty range these are the folds strictly
    /// containing its position.
    pub fn folds_in(&self, range: &Range<BufferOffset>) -> impl Iterator<Item = Fold> + '_ {
        let mut cursor = self.tree.cursor();
        cursor.seek(&BytesDim(range.start.get()), Bias::Right);
        let index = cursor.item().map_or(0, |block| {
            block
                .folds
                .first_ending_after(range.start.get().saturating_sub(cursor.start().bytes))
        });
        FoldsIn {
            cursor,
            index,
            start: range.start.get(),
            end: range.end.get(),
            done: false,
        }
    }
}

/// The iterator behind [`DisplayMap::folds_in`].
struct FoldsIn<'a> {
    cursor: Cursor<'a, BlockEntry>,
    index: usize,
    start: usize,
    end: usize,
    done: bool,
}

impl Iterator for FoldsIn<'_> {
    type Item = Fold;

    fn next(&mut self) -> Option<Fold> {
        if self.done {
            return None;
        }
        loop {
            let Some(block) = self.cursor.item() else {
                self.done = true;
                return None;
            };
            let base = self.cursor.start().bytes;
            let past_range = if self.start == self.end {
                base > self.end
            } else {
                base >= self.end
            };
            if past_range {
                self.done = true;
                return None;
            }
            match block.folds.get(self.index) {
                Some(fold) if base + fold.start >= self.end => {
                    // Everything after this fold starts even later. For an
                    // empty range this also excludes folds starting exactly
                    // at the position: only strictly containing folds match.
                    self.done = true;
                    return None;
                }
                Some(fold) => {
                    self.index += 1;
                    return Some(fold.to_fold(base));
                }
                None => {
                    self.cursor.next();
                    self.index = 0;
                }
            }
        }
    }
}
