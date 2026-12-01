//! Per-block fold storage: the `SumTree` item and block-local mapping.
//!
//! The tree holds one [`BlockEntry`] per top-level Markdown block. Folds are
//! stored relative to the block start behind an `Arc`, so a block that an edit
//! did not touch is shared between successive maps unchanged.

use std::ops::Range;
use std::sync::Arc;

use pica_buffer::Bias;
use pica_buffer::sum_tree::{Dimension, Item, Summary};

use super::candidates::BlockCache;
use super::{Fold, FoldKind};
use pica_buffer::BufferOffset;

/// A fold with block-relative coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct RelFold {
    pub(super) start: usize,
    pub(super) end: usize,
    /// Display offset (relative to the block) where the fold's text starts.
    pub(super) display_start: usize,
    pub(super) display_len: usize,
    pub(super) kind: FoldKind,
}

impl RelFold {
    fn display_end(&self) -> usize {
        self.display_start.saturating_add(self.display_len)
    }

    /// Returns the fold with absolute buffer coordinates.
    pub(super) fn to_fold(self, base: usize) -> Fold {
        Fold {
            range: BufferOffset::new(base + self.start)..BufferOffset::new(base + self.end),
            display_len: self.display_len,
            kind: self.kind,
        }
    }
}

/// The folds of one block, sorted and non-overlapping.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct FoldList {
    folds: Vec<RelFold>,
}

impl FoldList {
    /// Builds a list from sorted, non-overlapping `(range, display_len, kind)`
    /// triples, computing each fold's display start.
    pub(super) fn new(items: impl IntoIterator<Item = (Range<usize>, usize, FoldKind)>) -> Self {
        let mut folds = Vec::new();
        let (mut buffer_pos, mut display_pos) = (0usize, 0usize);
        for (range, display_len, kind) in items {
            let display_start = display_pos.saturating_add(range.start.saturating_sub(buffer_pos));
            folds.push(RelFold {
                start: range.start,
                end: range.end,
                display_start,
                display_len,
                kind,
            });
            buffer_pos = range.end;
            display_pos = display_start.saturating_add(display_len);
        }
        Self { folds }
    }

    pub(super) fn retained_bytes(&self) -> usize {
        size_of::<Self>() + 2 * size_of::<usize>() + self.folds.capacity() * size_of::<RelFold>()
    }

    pub(super) fn len(&self) -> usize {
        self.folds.len()
    }

    pub(super) fn get(&self, index: usize) -> Option<&RelFold> {
        self.folds.get(index)
    }

    /// Returns the display length of a block of `block_len` bytes.
    pub(super) fn display_len(&self, block_len: usize) -> usize {
        match self.folds.last() {
            Some(last) => last
                .display_end()
                .saturating_add(block_len.saturating_sub(last.end)),
            None => block_len,
        }
    }

    /// Index of the first fold ending after `offset`.
    pub(super) fn first_ending_after(&self, offset: usize) -> usize {
        self.folds.partition_point(|fold| fold.end <= offset)
    }

    /// The fold with `start <= offset < end`.
    pub(super) fn fold_at(&self, offset: usize) -> Option<&RelFold> {
        self.get(self.first_ending_after(offset))
            .filter(|fold| fold.start <= offset)
    }

    /// The buffer end and display end of fold `index - 1`, or the origin.
    fn before(&self, index: usize) -> (usize, usize) {
        index
            .checked_sub(1)
            .and_then(|previous| self.folds.get(previous))
            .map_or((0, 0), |fold| (fold.end, fold.display_end()))
    }

    /// Maps a block-relative buffer offset to a block-relative display offset.
    pub(super) fn to_display(&self, offset: usize, bias: Bias) -> usize {
        let index = self.first_ending_after(offset);
        match self.folds.get(index) {
            Some(fold) if offset > fold.start => match bias {
                Bias::Left => fold.display_start,
                Bias::Right => fold.display_end(),
            },
            _ => {
                let (buffer_end, display_end) = self.before(index);
                display_end.saturating_add(offset.saturating_sub(buffer_end))
            }
        }
    }

    /// Maps a block-relative display offset back to a block-relative buffer
    /// offset. `Left` picks the smallest and `Right` the largest buffer
    /// offset that shows at `display`.
    pub(super) fn to_buffer(&self, display: usize, bias: Bias) -> usize {
        match bias {
            Bias::Left => {
                let index = self
                    .folds
                    .partition_point(|fold| fold.display_end() < display);
                match self.folds.get(index) {
                    Some(fold) if display >= fold.display_start => {
                        if fold.display_len > 0 && display == fold.display_end() {
                            fold.end
                        } else {
                            fold.start
                        }
                    }
                    _ => self.plain_buffer(index, display),
                }
            }
            Bias::Right => {
                let index = self
                    .folds
                    .partition_point(|fold| fold.display_end() <= display);
                match self.folds.get(index) {
                    Some(fold) if display > fold.display_start => fold.end,
                    _ => self.plain_buffer(index, display),
                }
            }
        }
    }

    /// Maps `display` through the unfolded text that follows fold `index - 1`.
    fn plain_buffer(&self, index: usize, display: usize) -> usize {
        let (buffer_end, display_end) = self.before(index);
        buffer_end.saturating_add(display.saturating_sub(display_end))
    }
}

/// The tree's item: one top-level block.
#[derive(Clone)]
pub(super) struct BlockEntry {
    pub(super) len: usize,
    pub(super) display_len: usize,
    pub(super) folds: Arc<FoldList>,
    /// What lets the next build reuse this block; `None` for maps that were
    /// not built from a syntax tree.
    pub(super) cache: Option<Arc<BlockCache>>,
}

impl BlockEntry {
    pub(super) fn new(len: usize, folds: Arc<FoldList>, cache: Option<Arc<BlockCache>>) -> Self {
        Self {
            len,
            display_len: folds.display_len(len),
            folds,
            cache,
        }
    }
}

/// The cached totals of a run of blocks.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Totals {
    pub(super) bytes: usize,
    pub(super) display: usize,
    pub(super) folds: usize,
    pub(super) blocks: usize,
}

impl Summary for Totals {
    fn add_summary(&mut self, other: &Self) {
        self.bytes = self.bytes.saturating_add(other.bytes);
        self.display = self.display.saturating_add(other.display);
        self.folds = self.folds.saturating_add(other.folds);
        self.blocks = self.blocks.saturating_add(other.blocks);
    }
}

impl Item for BlockEntry {
    type Summary = Totals;

    fn summary(&self) -> Totals {
        Totals {
            bytes: self.len,
            display: self.display_len,
            folds: self.folds.len(),
            blocks: 1,
        }
    }
}

/// Seeks by buffer byte offset.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct BytesDim(pub(super) usize);

impl Dimension<Totals> for BytesDim {
    fn accumulate(&mut self, summary: &Totals) {
        self.0 = self.0.saturating_add(summary.bytes);
    }
}

/// Seeks by display byte offset.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct DisplayDim(pub(super) usize);

impl Dimension<Totals> for DisplayDim {
    fn accumulate(&mut self, summary: &Totals) {
        self.0 = self.0.saturating_add(summary.display);
    }
}

/// Seeks by block index.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct IndexDim(pub(super) usize);

impl Dimension<Totals> for IndexDim {
    fn accumulate(&mut self, summary: &Totals) {
        self.0 = self.0.saturating_add(summary.blocks);
    }
}
