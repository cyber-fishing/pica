//! The atomic unit of text change.

use std::ops::Range;

use serde::{Deserialize, Serialize};

use crate::anchor::map_through_replacement;
use crate::bias::Bias;
use crate::coords::BufferOffset;

/// Replaces the bytes in `range` with `replacement`.
///
/// `range` is expressed in the coordinates of the text *before* the edit and
/// must lie on UTF-8 character boundaries. Insertions use an empty range and
/// deletions use an empty replacement.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TextEdit {
    /// The byte range to replace, in pre-edit coordinates.
    pub range: Range<BufferOffset>,
    /// The text that takes the place of `range`.
    pub replacement: String,
}

impl TextEdit {
    /// Replaces `range` with `replacement`.
    #[must_use]
    pub fn replace(range: Range<BufferOffset>, replacement: impl Into<String>) -> Self {
        Self {
            range,
            replacement: replacement.into(),
        }
    }

    /// Inserts `text` at `at` without removing anything.
    #[must_use]
    pub fn insert(at: BufferOffset, text: impl Into<String>) -> Self {
        Self::replace(at..at, text)
    }

    /// Deletes `range`.
    #[must_use]
    pub fn delete(range: Range<BufferOffset>) -> Self {
        Self::replace(range, String::new())
    }

    /// Returns the number of bytes this edit removes.
    #[must_use]
    pub fn removed_len(&self) -> usize {
        BufferOffset::range_len(&self.range)
    }

    /// Returns the number of bytes this edit inserts.
    #[must_use]
    pub fn inserted_len(&self) -> usize {
        self.replacement.len()
    }

    /// Returns `true` when applying the edit cannot change the text.
    #[must_use]
    pub fn is_noop(&self) -> bool {
        self.removed_len() == 0 && self.replacement.is_empty()
    }
}

/// Coordinate-only summary of one edit in a sorted, non-overlapping batch:
/// bytes `[start, old_end)` of the pre-edit text were replaced by `new_len`
/// bytes.
///
/// Unlike [`InputEdit`], a batch of `EditSpan`s preserves every disjoint edit
/// separately so coordinate mapping on undo/redo never treats untouched spans
/// between edits as replaced.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EditSpan {
    /// Start of the replaced span in pre-edit coordinates.
    pub start: BufferOffset,
    /// End of the replaced span in pre-edit coordinates.
    pub old_end: BufferOffset,
    /// Number of bytes inserted in place of `[start, old_end)`.
    pub new_len: usize,
}

impl EditSpan {
    /// Summarises `edit` without retaining its replacement text.
    #[must_use]
    pub fn from_text_edit(edit: &TextEdit) -> Self {
        Self {
            start: edit.range.start,
            old_end: edit.range.end,
            new_len: edit.inserted_len(),
        }
    }

    /// Summarises every non-no-op edit of a sorted, non-overlapping batch.
    #[must_use]
    pub fn from_batch(edits: &[TextEdit]) -> Vec<Self> {
        edits
            .iter()
            .filter(|edit| !edit.is_noop())
            .map(Self::from_text_edit)
            .collect()
    }

    /// Returns the number of bytes removed in pre-edit coordinates.
    #[must_use]
    pub fn removed_len(self) -> usize {
        self.old_end.bytes_since(self.start)
    }

    /// Returns the number of bytes inserted in post-edit coordinates.
    #[must_use]
    pub const fn inserted_len(self) -> usize {
        self.new_len
    }

    /// Returns `true` when this span neither removes nor inserts any bytes.
    #[must_use]
    pub fn is_noop(self) -> bool {
        self.start == self.old_end && self.new_len == 0
    }

    /// Returns the sorted, non-overlapping inverse batch mapping post-edit
    /// coordinates back to pre-edit coordinates.
    #[must_use]
    pub fn invert_batch(spans: &[Self]) -> Vec<Self> {
        let mut removed = 0usize;
        let mut inserted = 0usize;
        let mut inverse = Vec::with_capacity(spans.len());
        for &span in spans {
            if span.is_noop() {
                continue;
            }
            let new_start = span.start.saturating_sub(removed) + inserted;
            let new_end = new_start + span.new_len;
            inverse.push(Self {
                start: new_start,
                old_end: new_end,
                new_len: span.removed_len(),
            });
            removed += span.removed_len();
            inserted += span.inserted_len();
        }
        inverse
    }

    /// Composes two sorted, non-overlapping batches where `first` maps
    /// `T0 -> T1` and `second` (in `T1` coordinates) maps `T1 -> T2`, returning
    /// a sorted, non-overlapping batch in `T0` coordinates mapping `T0 -> T2`.
    #[must_use]
    pub fn compose_batches(first: &[Self], second: &[Self]) -> Vec<Self> {
        let mut out = Vec::with_capacity(first.len() + second.len());
        let mut i = 0usize;
        let mut j = 0usize;
        let mut t0_cursor = 0usize;
        let mut t1_cursor = 0usize;

        while i < first.len() || j < second.len() {
            if let Some(a) = first.get(i)
                && a.is_noop()
            {
                i += 1;
                continue;
            }
            if let Some(b) = second.get(j)
                && b.is_noop()
            {
                j += 1;
                continue;
            }
            match (first.get(i).copied(), second.get(j).copied()) {
                (Some(a), None) => {
                    push_composed(&mut out, a);
                    t1_cursor += a.start.get().saturating_sub(t0_cursor) + a.new_len;
                    t0_cursor = a.old_end.get();
                    i += 1;
                }
                (None, Some(b)) => {
                    let b_t0_start = t0_cursor + b.start.get().saturating_sub(t1_cursor);
                    let b_t0_end = t0_cursor + b.old_end.get().saturating_sub(t1_cursor);
                    push_composed(
                        &mut out,
                        Self {
                            start: BufferOffset::new(b_t0_start),
                            old_end: BufferOffset::new(b_t0_end),
                            new_len: b.new_len,
                        },
                    );
                    j += 1;
                }
                (Some(a), Some(b)) => {
                    let a_t1_start = t1_cursor + a.start.get().saturating_sub(t0_cursor);
                    let a_t1_end = a_t1_start + a.new_len;
                    let b_t1_start = b.start.get();
                    let b_t1_end = b.old_end.get();

                    let same_point = a_t1_start == a_t1_end
                        && b_t1_start == b_t1_end
                        && a_t1_start == b_t1_start;
                    let merge_ab_touch = a_t1_end == b_t1_start
                        && (same_point
                            || (a.start == a.old_end && b.start == b.old_end)
                            || (a.new_len == 0 && b.new_len == 0));
                    let merge_ba_touch = b_t1_end == a_t1_start
                        && (same_point || (a.new_len == 0 && b.new_len == 0));

                    if a_t1_end < b_t1_start || (a_t1_end == b_t1_start && !merge_ab_touch) {
                        push_composed(&mut out, a);
                        t0_cursor = a.old_end.get();
                        t1_cursor = a_t1_end;
                        i += 1;
                    } else if b_t1_end < a_t1_start || (b_t1_end == a_t1_start && !merge_ba_touch) {
                        let b_t0_start = t0_cursor + b_t1_start.saturating_sub(t1_cursor);
                        let b_t0_end = t0_cursor + b_t1_end.saturating_sub(t1_cursor);
                        push_composed(
                            &mut out,
                            Self {
                                start: BufferOffset::new(b_t0_start),
                                old_end: BufferOffset::new(b_t0_end),
                                new_len: b.new_len,
                            },
                        );
                        j += 1;
                    } else {
                        let cluster_t1_start = a_t1_start.min(b_t1_start);
                        let cluster_t0_start = if b_t1_start < a_t1_start {
                            t0_cursor + b_t1_start.saturating_sub(t1_cursor)
                        } else {
                            a.start.get()
                        };
                        let mut cluster_t1_end = a_t1_end.max(b_t1_end);
                        let mut sum_b_removed = b.removed_len();
                        let mut sum_b_inserted = b.new_len;
                        t0_cursor = a.old_end.get();
                        t1_cursor = a_t1_end;
                        i += 1;
                        j += 1;

                        loop {
                            let mut progressed = false;
                            while let Some(next_a) = first.get(i).copied() {
                                if next_a.is_noop() {
                                    i += 1;
                                    continue;
                                }
                                let next_a_t1_start =
                                    t1_cursor + next_a.start.get().saturating_sub(t0_cursor);
                                let next_a_t1_end = next_a_t1_start + next_a.new_len;
                                let overlaps = next_a_t1_start < cluster_t1_end
                                    || (next_a_t1_start == cluster_t1_end
                                        && next_a_t1_start == next_a_t1_end
                                        && cluster_t1_start == cluster_t1_end);
                                if !overlaps {
                                    break;
                                }
                                t0_cursor = next_a.old_end.get();
                                t1_cursor = next_a_t1_end;
                                cluster_t1_end = cluster_t1_end.max(next_a_t1_end);
                                i += 1;
                                progressed = true;
                            }
                            while let Some(next_b) = second.get(j).copied() {
                                if next_b.is_noop() {
                                    j += 1;
                                    continue;
                                }
                                let next_b_t1_start = next_b.start.get();
                                let next_b_t1_end = next_b.old_end.get();
                                let overlaps = next_b_t1_start < cluster_t1_end
                                    || (next_b_t1_start == cluster_t1_end
                                        && next_b_t1_start == next_b_t1_end
                                        && cluster_t1_start == cluster_t1_end);
                                if !overlaps {
                                    break;
                                }
                                sum_b_removed += next_b.removed_len();
                                sum_b_inserted += next_b.new_len;
                                cluster_t1_end = cluster_t1_end.max(next_b_t1_end);
                                j += 1;
                                progressed = true;
                            }
                            if !progressed {
                                break;
                            }
                        }

                        let cluster_t0_end = t0_cursor + cluster_t1_end.saturating_sub(t1_cursor);
                        let cluster_t1_len = cluster_t1_end.saturating_sub(cluster_t1_start);
                        let cluster_t2_len =
                            cluster_t1_len.saturating_sub(sum_b_removed) + sum_b_inserted;
                        push_composed(
                            &mut out,
                            Self {
                                start: BufferOffset::new(cluster_t0_start),
                                old_end: BufferOffset::new(cluster_t0_end),
                                new_len: cluster_t2_len,
                            },
                        );
                    }
                }
                (None, None) => break,
            }
        }
        out
    }
}

fn push_composed(out: &mut Vec<EditSpan>, span: EditSpan) {
    if !span.is_noop() {
        out.push(span);
    }
}

/// The hull of a change: bytes `[start, old_end)` of the old text became
/// `[start, new_end)` of the new text.
///
/// Everything before `start` and everything from `old_end` (old) / `new_end`
/// (new) on is unchanged. It is what incremental reparsing and other panes'
/// selection mapping need after an undo or redo.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct InputEdit {
    /// Start of the changed span, the same in the old and the new text.
    pub start: BufferOffset,
    /// End of the changed span in the old text.
    pub old_end: BufferOffset,
    /// End of the changed span in the new text.
    pub new_end: BufferOffset,
}

impl InputEdit {
    /// Returns the smallest hull covering a sorted, non-overlapping batch in
    /// pre-edit coordinates, or `None` if the batch is empty or all no-ops.
    #[must_use]
    pub fn covering(edits: &[TextEdit]) -> Option<Self> {
        let mut changing = edits.iter().filter(|edit| !edit.is_noop());
        let first = changing.next()?;
        let last = changing.next_back().unwrap_or(first);
        let inserted: usize = edits.iter().map(TextEdit::inserted_len).sum();
        let removed: usize = edits.iter().map(TextEdit::removed_len).sum();
        let old_end = last.range.end;
        let new_end = BufferOffset::new(
            old_end
                .get()
                .saturating_add(inserted)
                .saturating_sub(removed),
        );
        Some(Self {
            start: first.range.start,
            old_end,
            new_end,
        })
    }

    /// Returns the hull of applying `self` and then `later`, where `later` is
    /// expressed in the coordinates of the text `self` produced.
    #[must_use]
    pub fn then(self, later: Self) -> Self {
        let old_end = if later.old_end >= self.new_end {
            self.old_end + later.old_end.bytes_since(self.new_end)
        } else {
            self.old_end
        };
        let new_end = if self.new_end >= later.old_end {
            later.new_end + self.new_end.bytes_since(later.old_end)
        } else {
            later.new_end
        };
        Self {
            start: self.start.min(later.start),
            old_end,
            new_end,
        }
    }

    /// Returns the hull of the reverse change (new text back to old text).
    #[must_use]
    pub fn inverse(self) -> Self {
        Self {
            start: self.start,
            old_end: self.new_end,
            new_end: self.old_end,
        }
    }

    /// Maps an offset in the old text to the new text, as
    /// [`transform_offset`](crate::transform_offset) does for a single edit
    /// replacing `[start, old_end)` with `new_end - start` bytes.
    #[must_use]
    pub fn transform_offset(self, offset: BufferOffset, bias: Bias) -> BufferOffset {
        map_through_replacement(
            offset,
            bias,
            self.start,
            self.old_end,
            self.new_end.bytes_since(self.start),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constructors_describe_insert_delete_and_replace() {
        let at = BufferOffset::new(3);
        let insert = TextEdit::insert(at, "你好");
        assert_eq!((insert.removed_len(), insert.inserted_len()), (0, 6));

        let delete = TextEdit::delete(at..at + 4);
        assert_eq!((delete.removed_len(), delete.inserted_len()), (4, 0));
        assert!(!delete.is_noop());

        assert!(TextEdit::insert(at, "").is_noop());
    }
}
