//! Per-block fold storage for [`ViewportProjection`](super::ViewportProjection).

use std::ops::Range;

use pica_buffer::BufferOffset;

use super::{Fold, FoldKind};

/// A fold with block-relative coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct RelFold {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) display_len: usize,
    pub(super) kind: FoldKind,
}

impl RelFold {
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
    /// triples.
    pub(super) fn new(items: impl IntoIterator<Item = (Range<usize>, usize, FoldKind)>) -> Self {
        let folds = items
            .into_iter()
            .map(|(range, display_len, kind)| RelFold {
                start: range.start,
                end: range.end,
                display_len,
                kind,
            })
            .collect();
        Self { folds }
    }

    pub(super) fn retained_bytes(&self) -> usize {
        size_of::<Self>() + 2 * size_of::<usize>() + self.folds.capacity() * size_of::<RelFold>()
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.folds.len()
    }

    pub(super) fn get(&self, index: usize) -> Option<&RelFold> {
        self.folds.get(index)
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
}
