//! The block-height tree behind virtualised scrolling (docs §8.3).
//!
//! A pane stores one entry per top-level Markdown block. Heights start as
//! cheap [`HeightEstimator`] guesses and are replaced by real measurements as
//! blocks are laid out. Every lookup between vertical position, block index and
//! buffer offset is O(log N) through [`SumTree`] dimensions.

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

/// The fixed-point quantum used for every height stored in the tree.
///
/// Heights are rounded to the nearest 1/256 logical pixel at the public
/// [`Pixels`] boundary. All summaries and vertical dimensions use integer
/// units, so their result cannot depend on the tree's grouping.
pub const HEIGHT_RESOLUTION: f32 = 1.0 / HEIGHT_SCALE as f32;

/// The largest total height one tree accepts.
pub const MAX_TOTAL_HEIGHT: Pixels = Pixels::new((MAX_HEIGHT_UNITS / HEIGHT_SCALE) as f32);

const HEIGHT_SCALE: u64 = 256;
const MAX_HEIGHT_UNITS: u64 = 1 << 60;

/// A height that cannot be represented by the fixed-point tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum HeightError {
    /// A block height was negative, NaN or infinite.
    #[error("block height must be finite and non-negative")]
    InvalidHeight,
    /// A block height or the resulting document total exceeds
    /// [`MAX_TOTAL_HEIGHT`].
    #[error("block height or document total exceeds the fixed-point limit")]
    HeightOverflow,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
struct HeightUnits(u64);

impl HeightUnits {
    fn new(height: Pixels) -> Result<Self, HeightError> {
        let value = height.get();
        if !value.is_finite() || value < 0.0 {
            return Err(HeightError::InvalidHeight);
        }
        let units = (f64::from(value) * HEIGHT_SCALE as f64).round();
        if units > MAX_HEIGHT_UNITS as f64 {
            return Err(HeightError::HeightOverflow);
        }
        Ok(Self(units as u64))
    }

    fn pixels(self) -> Pixels {
        pixels_of_units(self.0)
    }

    fn change_since(self, old: Self) -> Pixels {
        let change = self.0 as i64 - old.0 as i64;
        Pixels::new((change as f64 / HEIGHT_SCALE as f64) as f32)
    }
}

fn pixels_of_units(units: u64) -> Pixels {
    Pixels::new((units as f64 / HEIGHT_SCALE as f64) as f32)
}

/// The cached sum of a run of blocks.
#[derive(Clone, Copy, Debug, Default)]
struct HeightSummary {
    count: usize,
    bytes: usize,
    height: u64,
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
struct Entry {
    block: BlockHeight,
    height: HeightUnits,
}

impl Entry {
    fn new(mut block: BlockHeight) -> Result<Self, HeightError> {
        let height = HeightUnits::new(block.height)?;
        block.height = height.pixels();
        Ok(Self { block, height })
    }
}

impl Item for Entry {
    type Summary = HeightSummary;

    fn summary(&self) -> HeightSummary {
        HeightSummary {
            count: 1,
            bytes: self.block.len as usize,
            height: self.height.0,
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

/// Seeks by vertical position in the same fixed-point units as the summary.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
struct YDim(i64);

impl YDim {
    fn at(y: Pixels) -> Self {
        let value = f64::from(y.get());
        if value.is_nan() {
            return Self(MAX_HEIGHT_UNITS as i64);
        }
        // Floor is exact for a "first end strictly greater than y" seek: a
        // position just below an edge stays in the preceding block, while an
        // exact edge selects the following one. Every negative position maps
        // before the first block; huge positions saturate past the document.
        let units = (value * HEIGHT_SCALE as f64).floor();
        Self(units.clamp(-1.0, MAX_HEIGHT_UNITS as f64) as i64)
    }
}

impl Dimension<HeightSummary> for YDim {
    fn accumulate(&mut self, summary: &HeightSummary) {
        self.0 += summary.height as i64;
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
    ///
    /// Valid heights are quantized to [`HEIGHT_RESOLUTION`].
    ///
    /// # Panics
    ///
    /// Panics on invalid geometry. Use [`Self::try_from_blocks`] to handle the
    /// error without panicking.
    #[must_use]
    #[allow(
        clippy::panic,
        reason = "the checked constructor is available for fallible callers"
    )]
    pub fn from_blocks(blocks: impl IntoIterator<Item = BlockHeight>) -> Self {
        match Self::try_from_blocks(blocks) {
            Ok(tree) => tree,
            Err(error) => panic!("invalid HeightSumTree: {error}"),
        }
    }

    /// Builds a tree, rejecting invalid heights or a total above
    /// [`MAX_TOTAL_HEIGHT`] without constructing a partial tree.
    pub fn try_from_blocks(
        blocks: impl IntoIterator<Item = BlockHeight>,
    ) -> Result<Self, HeightError> {
        let mut entries = Vec::new();
        let mut total = 0_u64;
        for block in blocks {
            let entry = Entry::new(block)?;
            total = checked_total(total, entry.height.0)?;
            entries.push(entry);
        }
        Ok(Self {
            tree: entries.into_iter().collect(),
            current_width_epoch: None,
        })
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
        pixels_of_units(self.tree.summary().height)
    }

    /// Iterates over the blocks in document order.
    pub fn iter(&self) -> impl Iterator<Item = BlockHeight> + '_ {
        self.tree
            .iter()
            .map(|entry| self.visible_height(entry.block))
    }

    /// Returns the block at `index`. O(log N).
    #[must_use]
    pub fn get(&self, index: usize) -> Option<BlockHeight> {
        self.entry(index)
            .map(|entry| self.visible_height(entry.block))
    }

    /// Replaces the entries in `old` with `new_blocks`, for example after an
    /// edit changed those blocks. Out-of-range ends are clamped. O(log N + M).
    ///
    /// # Panics
    ///
    /// Panics on invalid geometry. Use [`Self::try_splice`] to handle the error.
    #[allow(
        clippy::panic,
        reason = "the checked splice is available for fallible callers"
    )]
    pub fn splice(&mut self, old: Range<usize>, new_blocks: impl IntoIterator<Item = BlockHeight>) {
        if let Err(error) = self.try_splice(old, new_blocks) {
            panic!("invalid HeightSumTree splice: {error}");
        }
    }

    /// Replaces entries atomically. Invalid heights or an overflowing resulting
    /// total leave the original tree unchanged.
    pub fn try_splice(
        &mut self,
        old: Range<usize>,
        new_blocks: impl IntoIterator<Item = BlockHeight>,
    ) -> Result<(), HeightError> {
        let count = self.block_count();
        let start = old.start.min(count);
        let end = old.end.clamp(start, count);
        let entries = new_blocks
            .into_iter()
            .map(Entry::new)
            .collect::<Result<Vec<_>, _>>()?;
        let removed = self.units_of_block(end) - self.units_of_block(start);
        let mut total = self.tree.summary().height - removed;
        for entry in &entries {
            total = checked_total(total, entry.height.0)?;
        }
        self.tree
            .splice(CountDim(start)..CountDim(end), Bias::Right, entries);
        Ok(())
    }

    /// Records a measured height for block `index` and returns the signed
    /// change in height (new minus old; negative when the block shrank), or
    /// `None` when there is no such block. O(log N).
    ///
    /// # Panics
    ///
    /// Panics on invalid geometry. Use [`Self::try_set_measured`] to handle it.
    #[allow(
        clippy::panic,
        reason = "the checked measurement is available for fallible callers"
    )]
    pub fn set_measured(
        &mut self,
        index: usize,
        height: Pixels,
        width_epoch: u64,
    ) -> Option<Pixels> {
        match self.try_set_measured(index, height, width_epoch) {
            Ok(change) => change,
            Err(error) => panic!("invalid measured height: {error}"),
        }
    }

    /// Records a measured height atomically, rejecting invalid geometry without
    /// changing the tree. The returned delta is the exact fixed-point change.
    pub fn try_set_measured(
        &mut self,
        index: usize,
        height: Pixels,
        width_epoch: u64,
    ) -> Result<Option<Pixels>, HeightError> {
        let height = HeightUnits::new(height)?;
        let Some(old) = self.entry(index) else {
            return Ok(None);
        };
        let change = height.change_since(old.height);
        let measured = BlockHeight {
            height: height.pixels(),
            state: HeightState::Measured,
            width_epoch,
            ..old.block
        };
        self.try_splice(index..index + 1, [measured])?;
        Ok(Some(change))
    }

    /// Marks every [`HeightState::Measured`] entry whose width epoch differs
    /// from `width_epoch` as [`HeightState::Stale`] when read; estimated
    /// entries stay estimated. O(1): no leaf or summary is rewritten.
    pub fn mark_stale_except(&mut self, width_epoch: u64) {
        self.current_width_epoch = Some(width_epoch);
    }

    fn entry(&self, index: usize) -> Option<Entry> {
        let mut cursor = self.tree.cursor();
        cursor.seek(&CountDim(index), Bias::Right);
        cursor.item().copied()
    }

    fn units_of_block(&self, index: usize) -> u64 {
        let mut cursor = self.tree.cursor();
        cursor.seek(&CountDim(index), Bias::Right);
        cursor.start().height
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
        cursor.seek(&YDim::at(y), Bias::Right);
        if cursor.item().is_some() {
            return Some((cursor.start().count, pixels_of_units(cursor.start().height)));
        }
        let last = self.tree.last()?;
        let top = self.tree.summary().height - last.height.0;
        Some((self.block_count().saturating_sub(1), pixels_of_units(top)))
    }

    /// Returns the y of the top edge of block `index`, or the total height
    /// when `index` is at or past the block count. O(log N).
    #[must_use]
    pub fn y_of_block(&self, index: usize) -> Pixels {
        let mut cursor = self.tree.cursor();
        cursor.seek(&CountDim(index), Bias::Right);
        pixels_of_units(cursor.start().height)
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

fn checked_total(total: u64, added: u64) -> Result<u64, HeightError> {
    total
        .checked_add(added)
        .filter(|total| *total <= MAX_HEIGHT_UNITS)
        .ok_or(HeightError::HeightOverflow)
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
