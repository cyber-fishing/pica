//! The block-height tree behind virtualised scrolling (docs §8.3).
//!
//! A pane stores one entry per top-level Markdown block. Heights start as
//! cheap [`HeightEstimator`] guesses and are replaced by real measurements as
//! blocks are laid out. Every lookup between vertical position, block index and
//! buffer offset is O(log N) through [`SumTree`] dimensions.

use std::cmp::Ordering;
use std::ops::Range;

use pica_buffer::sum_tree::{Dimension, Item, SumTree, Summary};
use pica_buffer::{Bias, BufferOffset};

use crate::pixels::Pixels;

/// How trustworthy a block's stored height is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HeightState {
    /// A guess from [`HeightEstimator`]; the block was never laid out.
    Estimated,
    /// A height produced by real layout at `width_epoch`.
    Measured,
    /// Laid out for a different width than the current one; the stored height
    /// is only a hint until the block is measured again.
    Stale,
}

/// The layout facts the tree keeps about one top-level block.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BlockHeight {
    /// The block's length in UTF-8 bytes.
    pub len: u32,
    /// The block's height.
    pub height: Pixels,
    /// How the height was obtained.
    pub state: HeightState,
    /// The layout-width generation the height belongs to.
    pub width_epoch: u64,
}

/// The cached sum of a run of blocks.
#[derive(Clone, Copy, Debug, Default)]
struct HeightSummary {
    count: usize,
    bytes: usize,
    height: f32,
}

impl Summary for HeightSummary {
    fn add_summary(&mut self, other: &Self) {
        self.count += other.count;
        self.bytes += other.bytes;
        self.height += other.height;
    }
}

/// The tree's item; private so `Item` stays out of the public API.
#[derive(Clone, Copy, Debug)]
struct Entry(BlockHeight);

impl Item for Entry {
    type Summary = HeightSummary;

    fn summary(&self) -> HeightSummary {
        HeightSummary {
            count: 1,
            bytes: self.0.len as usize,
            height: self.0.height.get(),
        }
    }
}

/// Seeks by block index.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
struct CountDim(usize);

impl Dimension<HeightSummary> for CountDim {
    fn accumulate(&mut self, summary: &HeightSummary) {
        self.0 += summary.count;
    }
}

/// Seeks by byte offset.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
struct BytesDim(usize);

impl Dimension<HeightSummary> for BytesDim {
    fn accumulate(&mut self, summary: &HeightSummary) {
        self.0 += summary.bytes;
    }
}

/// Seeks by vertical position, ordered totally so a NaN cannot break a seek.
#[derive(Clone, Copy, Debug, Default)]
struct YDim(f32);

impl PartialEq for YDim {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for YDim {}

impl PartialOrd for YDim {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for YDim {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.total_cmp(&other.0)
    }
}

impl Dimension<HeightSummary> for YDim {
    fn accumulate(&mut self, summary: &HeightSummary) {
        self.0 += summary.height;
    }
}

/// Block heights of one pane, indexed by block, vertical position and buffer
/// offset.
#[derive(Clone, Debug, Default)]
pub struct HeightSumTree {
    tree: SumTree<Entry>,
    /// `None` preserves the states supplied to `from_blocks`; once a width
    /// change occurs, stale state is derived at read time instead of rewriting
    /// every entry.
    current_width_epoch: Option<u64>,
}

impl HeightSumTree {
    /// Creates an empty tree.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Builds a tree from `blocks` in document order. O(N).
    #[must_use]
    pub fn from_blocks(blocks: impl IntoIterator<Item = BlockHeight>) -> Self {
        Self {
            tree: blocks.into_iter().map(Entry).collect(),
            current_width_epoch: None,
        }
    }

    /// Returns the number of blocks.
    #[must_use]
    pub fn block_count(&self) -> usize {
        self.tree.summary().count
    }

    /// Returns the number of document bytes the blocks cover.
    #[must_use]
    pub fn total_len(&self) -> usize {
        self.tree.summary().bytes
    }

    /// Returns the summed height of all blocks.
    #[must_use]
    pub fn total_height(&self) -> Pixels {
        Pixels::new(self.tree.summary().height)
    }

    /// Iterates over the blocks in document order.
    pub fn iter(&self) -> impl Iterator<Item = BlockHeight> + '_ {
        self.tree.iter().map(|entry| self.visible_height(entry.0))
    }

    /// Returns the block at `index`. O(log N).
    #[must_use]
    pub fn get(&self, index: usize) -> Option<BlockHeight> {
        let mut cursor = self.tree.cursor();
        cursor.seek(&CountDim(index), Bias::Right);
        cursor.item().map(|entry| self.visible_height(entry.0))
    }

    /// Replaces the entries in `old` with `new_blocks`, for example after an
    /// edit changed those blocks. Out-of-range ends are clamped. O(log N + M).
    pub fn splice(&mut self, old: Range<usize>, new_blocks: impl IntoIterator<Item = BlockHeight>) {
        let count = self.block_count();
        let start = old.start.min(count);
        let end = old.end.clamp(start, count);
        self.tree.splice(
            CountDim(start)..CountDim(end),
            Bias::Right,
            new_blocks.into_iter().map(Entry),
        );
    }

    /// Records a measured height for block `index` and returns the signed
    /// change in height (new minus old; negative when the block shrank), or
    /// `None` when there is no such block. O(log N).
    pub fn set_measured(
        &mut self,
        index: usize,
        height: Pixels,
        width_epoch: u64,
    ) -> Option<Pixels> {
        let old = self.get(index)?;
        let measured = BlockHeight {
            height,
            state: HeightState::Measured,
            width_epoch,
            ..old
        };
        self.splice(index..index + 1, [measured]);
        Some(height - old.height)
    }

    /// Marks every [`HeightState::Measured`] entry whose width epoch differs
    /// from `width_epoch` as [`HeightState::Stale`] when read; estimated
    /// entries stay estimated. O(1): no leaf or summary is rewritten.
    pub fn mark_stale_except(&mut self, width_epoch: u64) {
        self.current_width_epoch = Some(width_epoch);
    }

    fn visible_height(&self, mut block: BlockHeight) -> BlockHeight {
        if self.current_width_epoch.is_some_and(|current| {
            block.state == HeightState::Measured && block.width_epoch != current
        }) {
            block.state = HeightState::Stale;
        }
        block
    }

    /// Returns the block containing vertical position `y` and the y of its top
    /// edge. Positions above the first block give block 0 and positions past
    /// the end give the last block. `None` when the tree is empty. O(log N).
    #[must_use]
    pub fn block_at_y(&self, y: Pixels) -> Option<(usize, Pixels)> {
        let mut cursor = self.tree.cursor();
        cursor.seek(&YDim(y.get()), Bias::Right);
        if cursor.item().is_some() {
            return Some((cursor.start().count, Pixels::new(cursor.start().height)));
        }
        let last = self.tree.last()?;
        let top = self.tree.summary().height - last.0.height.get();
        Some((self.block_count().saturating_sub(1), Pixels::new(top)))
    }

    /// Returns the y of the top edge of block `index`, or the total height
    /// when `index` is at or past the block count. O(log N).
    #[must_use]
    pub fn y_of_block(&self, index: usize) -> Pixels {
        let mut cursor = self.tree.cursor();
        cursor.seek(&CountDim(index), Bias::Right);
        Pixels::new(cursor.start().height)
    }

    /// Returns the block containing `offset`; the end of the document belongs
    /// to the last block. `None` when the tree is empty or `offset` is past
    /// the end. O(log N).
    #[must_use]
    pub fn block_at_offset(&self, offset: BufferOffset) -> Option<usize> {
        let mut cursor = self.tree.cursor();
        cursor.seek(&BytesDim(offset.get()), Bias::Right);
        if cursor.item().is_some() {
            return Some(cursor.start().count);
        }
        let count = self.block_count();
        (count > 0 && offset.get() == self.total_len()).then(|| count - 1)
    }

    /// Returns the start byte of block `index`, or the document length when
    /// `index` is at or past the block count. O(log N).
    #[must_use]
    pub fn offset_of_block(&self, index: usize) -> BufferOffset {
        let mut cursor = self.tree.cursor();
        cursor.seek(&CountDim(index), Bias::Right);
        BufferOffset::new(cursor.start().bytes)
    }
}

/// A deliberately cheap height guess that never shapes text.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeightEstimator {
    /// The height of one text line.
    pub line_height: Pixels,
    /// How many bytes of a block are assumed to fit on one wrapped line.
    pub bytes_per_line: u32,
    /// The vertical gap added below every block.
    pub block_spacing: Pixels,
}

impl Default for HeightEstimator {
    fn default() -> Self {
        Self {
            line_height: Pixels::new(24.0),
            bytes_per_line: 80,
            block_spacing: Pixels::new(8.0),
        }
    }
}

impl HeightEstimator {
    /// Estimates the height of a block of `block_len` bytes containing
    /// `line_breaks` line breaks: the larger of its explicit lines and its
    /// wrapped length, at least one line, plus the block spacing.
    #[must_use]
    pub fn estimate(&self, block_len: u32, line_breaks: u32) -> Pixels {
        let wrapped = block_len.div_ceil(self.bytes_per_line.max(1));
        let lines = line_breaks.max(wrapped).max(1);
        Pixels::new(lines as f32 * self.line_height.get() + self.block_spacing.get())
    }
}
