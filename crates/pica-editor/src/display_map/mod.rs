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

mod block;
mod candidates;
mod coords;
mod error;
mod movement;
mod reveal;
mod rules;
#[cfg(test)]
mod tests;

use std::fmt;
use std::ops::Range;
use std::sync::Arc;

use pica_buffer::sum_tree::{Cursor, SumTree};
use pica_buffer::{Bias, BufferOffset, Rope};
use pica_markdown::{GreenChild, SyntaxTree};

use block::{BlockEntry, BytesDim, DisplayDim, FoldList, Totals};
use candidates::BlockCache;
pub use coords::{DisplayOffset, DisplayPoint};
pub use error::DisplayMapError;
pub use movement::{Direction, caret_step};
use reveal::RevealSet;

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
    /// Builds the projection of `text` under `policy`.
    ///
    /// `reveal` are buffer ranges (selections, the IME marked range) whose
    /// syntax must stay visible: a fold is dropped when a reveal range
    /// intersects or touches the syntax node it belongs to (both ends
    /// inclusive). Quote, list, task and continuation-line markers have no
    /// owner node and are never revealed: they stay folded whatever `reveal`
    /// holds.
    ///
    /// `previous` is an earlier map of the same pane. Blocks whose green node
    /// is identical (`Arc::ptr_eq`) reuse their computed fold candidates,
    /// which are independent of `reveal`.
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
        let epoch = syntax.reference_epoch();
        if policy == ProjectionPolicy::RawSource || syntax.green().text_len() as usize != buffer_len
        {
            return Self::identity(policy, buffer_len);
        }
        let reveal = RevealSet::new(reveal);
        let reusable = previous.map_or_else(Vec::new, |previous| previous.reusable_caches(epoch));
        let matched = match_blocks(syntax, &reusable);
        let entries = matched
            .into_iter()
            .enumerate()
            .filter_map(|(index, cached)| {
                let range = syntax.top_level_range(index)?;
                let cache = match cached {
                    Some(cache) => cache,
                    None => {
                        let block = syntax.top_level_block(index)?;
                        let candidates = rules::block_candidates(text, syntax, &block);
                        Arc::new(BlockCache::new(Arc::clone(block.green()), candidates))
                    }
                };
                let len = BufferOffset::range_len(&range);
                let folds = if reveal.touches(range.start.get(), range.end.get()) {
                    Arc::new(cache.folds_without_revealed(range.start.get(), &reveal))
                } else {
                    Arc::clone(&cache.default_folds)
                };
                Some(BlockEntry::new(len, folds, Some(cache)))
            });
        Self {
            policy,
            buffer_len,
            reference_epoch: epoch,
            tree: entries.collect(),
        }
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
            tree: Self::single_block(buffer_len, Arc::new(list)),
        })
    }

    /// A map without folds.
    fn identity(policy: ProjectionPolicy, buffer_len: usize) -> Self {
        Self {
            policy,
            buffer_len,
            reference_epoch: 0,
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

    /// The caches of every block, when this map was built from a syntax tree
    /// with reference epoch `epoch`; empty otherwise.
    fn reusable_caches(&self, epoch: u64) -> Vec<Arc<BlockCache>> {
        if self.policy != ProjectionPolicy::LiveWysiwyg || self.reference_epoch != epoch {
            return Vec::new();
        }
        let caches: Vec<_> = self
            .tree
            .iter()
            .filter_map(|entry| entry.cache.clone())
            .collect();
        if caches.len() == self.tree.iter().count() {
            caches
        } else {
            Vec::new()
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

    /// How many of this map's blocks share their cached candidates with a
    /// block of `other`.
    #[cfg(test)]
    fn shared_block_count(&self, other: &Self) -> usize {
        let theirs: Vec<_> = other.tree.iter().filter_map(|e| e.cache.as_ref()).collect();
        self.tree
            .iter()
            .filter_map(|entry| entry.cache.as_ref())
            .filter(|ours| theirs.iter().any(|them| Arc::ptr_eq(ours, them)))
            .count()
    }
}

/// Pairs every top-level block of `syntax` with a cache from `previous` when
/// its green node is identical.
///
/// A reparse shares the untouched blocks before and after the edit, so
/// matching the common prefix and suffix finds all of them without hashing.
fn match_blocks(syntax: &SyntaxTree, previous: &[Arc<BlockCache>]) -> Vec<Option<Arc<BlockCache>>> {
    let count = syntax.top_level_count();
    let same = |index: usize, cache: &Arc<BlockCache>| {
        syntax
            .green()
            .children()
            .get(index)
            .and_then(GreenChild::as_node)
            .is_some_and(|green| Arc::ptr_eq(green, &cache.green))
    };
    let mut matched: Vec<Option<Arc<BlockCache>>> = vec![None; count];
    let limit = count.min(previous.len());
    let mut prefix = 0;
    while prefix < limit
        && previous
            .get(prefix)
            .is_some_and(|cache| same(prefix, cache))
    {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < limit - prefix
        && previous
            .get(previous.len() - 1 - suffix)
            .is_some_and(|cache| same(count - 1 - suffix, cache))
    {
        suffix += 1;
    }
    for index in 0..prefix {
        if let (Some(slot), Some(cache)) = (matched.get_mut(index), previous.get(index)) {
            *slot = Some(Arc::clone(cache));
        }
    }
    for offset in 0..suffix {
        if let (Some(slot), Some(cache)) = (
            matched.get_mut(count - 1 - offset),
            previous.get(previous.len() - 1 - offset),
        ) {
            *slot = Some(Arc::clone(cache));
        }
    }
    matched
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
