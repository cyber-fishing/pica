//! Streaming construction of a single undoable batch of replacements.
//!
//! Dense batches have two distinct representations. Adjacent writes use
//! bounded strings to avoid a tree splice per hit. Position mapping still
//! sees every original hit, including gaps and boundaries inside a write.
//! Undo uses the same coordinate stream with old/new lengths swapped.

use std::ops::Range;
use std::sync::Arc;

use crate::anchor::transform_offset_iter;
use crate::{
    Bias, BufferOffset, EditError, EditSpan, InputEdit, RangeError, Rope, RopeReader, TextSource,
};

/// A user edit with one undo boundary, built by [`BulkEditBuilder`].
/// Only the physical writes are coalesced. Commit via [`crate::UndoHistory::apply_bulk`].
#[derive(Clone, Debug)]
pub struct BulkEdit {
    pub(crate) base: Rope,
    text: Rope,
    hull: InputEdit,
    writes: usize,
    positions: BulkPositions,
}

impl BulkEdit {
    /// The prepared text, sharing unchanged regions with the original.
    #[must_use]
    pub fn text(&self) -> &Rope {
        &self.text
    }

    /// The combined change for incremental parsing.
    #[must_use]
    pub fn hull(&self) -> InputEdit {
        self.hull
    }

    /// Number of physical rope writes, independent of the hit count.
    #[must_use]
    pub fn write_count(&self) -> usize {
        self.writes
    }

    /// The logical replacements, independent of write chunking.
    #[must_use]
    pub fn positions(&self) -> &BulkPositions {
        &self.positions
    }
}

/// Builds replacements against a single immutable document revision.
/// The caller must commit the result against that same revision.
pub struct BulkEditBuilder<'a> {
    source: RopeReader<'a>,
    base: &'a Rope,
    text: Rope,
    start: Option<BufferOffset>,
    chunk: String,
    chunk_start: [usize; 2],
    writes: usize,
    index: Index,
    last: Option<([usize; 3], usize)>,
    ends: [usize; 2],
    count: usize,
}

impl<'a> BulkEditBuilder<'a> {
    /// Starts an empty batch for the given text.
    #[must_use]
    pub fn new(text: &'a Rope) -> Self {
        Self {
            source: text.reader(),
            base: text,
            text: text.clone(),
            start: None,
            chunk: String::new(),
            chunk_start: [0, 0],
            writes: 0,
            index: Index::default(),
            last: None,
            ends: [0, 0],
            count: 0,
        }
    }

    /// Adds a logical replacement in ascending pre-edit order.
    ///
    /// # Errors
    ///
    /// Rejects invalid UTF-8 ranges and out-of-order or overlapping edits
    /// without changing the batch.
    pub fn push(&mut self, range: Range<BufferOffset>, replacement: &str) -> Result<(), EditError> {
        let index = self.count;
        self.check(&range)
            .map_err(|source| EditError::InvalidRange { index, source })?;
        if range.start.get() < self.ends[0] {
            return Err(EditError::Overlapping {
                index,
                previous: index.saturating_sub(1),
            });
        }
        if range.is_empty() && replacement.is_empty() {
            return Ok(());
        }
        let gap = range.start.get() - self.ends[0];
        let removed = BufferOffset::range_len(&range);
        // Copy short gaps only. Keep large unchanged regions shared and
        // bound both input and output chunks, even for deletions.
        const CHUNK: usize = 16 * 1024;
        if self.count == 0
            || gap > 32
            || range.end.get() - self.chunk_start[0] > CHUNK
            || self.chunk.len() + gap + replacement.len() > CHUNK
        {
            if self.count > 0 {
                self.flush()?;
            }
            self.chunk_start = [range.start.get(), self.ends[1] + gap];
        } else if gap > 0 {
            self.chunk.push_str(
                &self
                    .source
                    .slice(BufferOffset::new(self.ends[0])..range.start),
            );
        }
        self.start.get_or_insert(range.start);
        self.chunk.push_str(replacement);
        self.record([gap, removed, replacement.len()]);
        self.ends = [range.end.get(), self.ends[1] + gap + replacement.len()];
        self.count += 1;
        Ok(())
    }

    fn flush(&mut self) -> Result<(), EditError> {
        let [input, output] = self.chunk_start;
        let start = BufferOffset::new(output);
        let end = start + (self.ends[0] - input);
        self.text
            .replace(start..end, &self.chunk)
            .map_err(|source| EditError::InvalidRange {
                index: self.count - 1,
                source,
            })?;
        self.writes += 1;
        self.chunk.clear();
        Ok(())
    }

    fn check(&self, range: &Range<BufferOffset>) -> Result<(), RangeError> {
        if range.end < range.start {
            return Err(RangeError::Inverted {
                start: range.start,
                end: range.end,
            });
        }
        // The reader caches its current chunk so sequential validation
        // doesn't descend the rope for each endpoint of each hit.
        for offset in [range.start, range.end] {
            if offset.get() > self.source.len() {
                return Err(RangeError::OutOfBounds {
                    offset,
                    len: self.source.len(),
                });
            }
            if !self.source.is_char_boundary(offset) {
                return Err(RangeError::NotCharBoundary { offset });
            }
        }
        Ok(())
    }

    fn record(&mut self, lengths: [usize; 3]) {
        if self.count.is_multiple_of(256) {
            self.index.pages.push(Page {
                ends: self.ends,
                start: self.index.bytes.len(),
            });
        } else if let Some((previous, at)) = self.last
            && previous == lengths
        {
            self.index.bytes[at] += 1;
            return;
        }
        self.last = Some((lengths, self.index.bytes.len()));
        // Repeat count minus one, followed by three unsigned variable-length
        // integers. Common single-byte replacements cost four bytes per run.
        self.index.bytes.push(0);
        for mut length in lengths {
            while length >= 128 {
                self.index.bytes.push((length as u8) | 128);
                length >>= 7;
            }
            self.index.bytes.push(length as u8);
        }
    }

    /// Finishes all writes on the private rope. An empty batch returns `None`.
    ///
    /// # Errors
    ///
    /// Returns an edit error on inconsistent chunk coordinates.
    pub fn finish(mut self) -> Result<Option<BulkEdit>, EditError> {
        let Some(start) = self.start else {
            return Ok(None);
        };
        self.flush()?;
        Ok(Some(BulkEdit {
            base: self.base.clone(),
            text: self.text,
            hull: InputEdit {
                start,
                old_end: BufferOffset::new(self.ends[0]),
                new_end: BufferOffset::new(self.ends[1]),
            },
            writes: self.writes,
            positions: BulkPositions {
                index: Arc::new(self.index),
                reverse: false,
            },
        }))
    }
}

#[derive(Debug, Default)]
struct Index {
    pages: Vec<Page>,
    bytes: Vec<u8>,
}

#[derive(Debug)]
struct Page {
    // The input and output end of the last edit on the previous page.
    ends: [usize; 2],
    start: usize,
}

/// A shared, bidirectional coordinate map for a [`BulkEdit`].
#[derive(Clone, Debug)]
pub struct BulkPositions {
    index: Arc<Index>,
    reverse: bool,
}

impl BulkPositions {
    pub(crate) fn invert(&mut self) {
        self.reverse = !self.reverse;
    }

    /// Maps one original position with exactly the rules of [`crate::transform_offset`].
    #[must_use]
    pub fn transform(&self, at: BufferOffset, bias: Bias) -> BufferOffset {
        let side = usize::from(self.reverse);
        // For several insertions at the same point, Left needs the first
        // touching page and Right needs the last, also on reverse deletes.
        let found = self.index.pages.partition_point(|page| match bias {
            Bias::Left => page.ends[side] < at.get(),
            Bias::Right => page.ends[side] <= at.get(),
        });
        let page = &self.index.pages[found.saturating_sub(1)];
        let local = at.saturating_sub(page.ends[side]);
        let mapped = transform_offset_iter(local, bias, self.spans(page.start));
        mapped + page.ends[1 - side]
    }

    fn spans(&self, start: usize) -> impl Iterator<Item = EditSpan> + '_ {
        let mut bytes = self.index.bytes[start..].iter().copied();
        let mut end = BufferOffset::ZERO;
        let mut left = 0;
        let mut lengths = [0; 3];
        std::iter::from_fn(move || {
            if left == 0 {
                left = usize::from(bytes.next()?) + 1;
                for len in &mut lengths {
                    *len = 0;
                    let mut shift = 0;
                    loop {
                        let byte = bytes.next()?;
                        *len |= usize::from(byte & 127) << shift;
                        if byte < 128 {
                            break;
                        }
                        shift += 7;
                    }
                }
                if self.reverse {
                    lengths.swap(1, 2);
                }
            }
            left -= 1;
            let start = end + lengths[0];
            end = start + lengths[1];
            Some(EditSpan {
                start,
                old_end: end,
                new_len: lengths[2],
            })
        })
    }

    // Only needed when an explicit Ignore edit folds into a previous bulk step.
    pub(crate) fn expanded(&self) -> Vec<EditSpan> {
        self.spans(0).collect()
    }
}
