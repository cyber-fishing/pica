//! Logical (BufferOffset / grapheme / fold-aware) caret motions.

use pica_buffer::{Bias, BufferOffset, Rope, Selection, TextSource};
use pica_editor::{
    Direction, DocumentSession, FoldSource, PaneState, ViewportProjection, caret_step,
};

use super::WORD_PROBE_LIMIT;

/// Motion keys this module implements, matching the GPUI editor's `Motion`
/// minus paging, which is repeated Up/Down supplied by the host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion {
    /// One grapheme left, skipping hidden folds.
    Left,
    /// One grapheme right, skipping hidden folds.
    Right,
    /// To the previous word start.
    WordLeft,
    /// To the next word end.
    WordRight,
    /// To the start of the logical row.
    LineStart,
    /// To the end of the logical row.
    LineEnd,
    /// To the start of the document.
    DocStart,
    /// To the end of the document.
    DocEnd,
    /// One logical row up, keeping the vertical goal.
    Up,
    /// One logical row down, keeping the vertical goal.
    Down,
    /// One viewport page up, keeping the vertical goal.
    PageUp(usize),
    /// One viewport page down, keeping the vertical goal.
    PageDown(usize),
}

/// Where vertical motion aims inside every row: a grapheme cluster index from
/// the row start. It is independent of glyph widths and byte lengths, so it
/// survives CJK, emoji and combining marks unchanged.
///
/// A host stores the goal between key presses together with the caret it
/// belongs to ([`Self::head`]). Consecutive Up/Down steps keep one goal even
/// over a short row; any other caret move makes it stale, so the next
/// vertical step starts from the caret's own column again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VerticalGoal {
    /// Grapheme cluster index of the caret from its row's start.
    pub graphemes: usize,
    /// The primary caret this goal was captured at or last moved to.
    pub head: BufferOffset,
}

impl VerticalGoal {
    /// Captures the goal for `caret`.
    #[must_use]
    pub fn at(text: &Rope, caret: BufferOffset) -> Self {
        let row_start = text
            .line_range(text.offset_to_point(caret).row)
            .map_or(BufferOffset::ZERO, |row| row.start);
        Self {
            graphemes: graphemes_from(text, row_start, caret),
            head: caret,
        }
    }

    /// Returns the offset `graphemes` clusters after `start`, clamped to
    /// `end`, which is row content without its line terminator.
    #[must_use]
    pub fn offset_in(&self, text: &Rope, start: BufferOffset, end: BufferOffset) -> BufferOffset {
        let mut at = start.min(end);
        for _ in 0..self.graphemes {
            let next = text.next_grapheme_boundary(at);
            if next >= end {
                return end;
            }
            at = next;
        }
        at
    }
}

/// Counts whole grapheme clusters from `from` to `to`. If `to` is not on a
/// grapheme boundary the count stops at the last boundary before it.
#[must_use]
pub fn graphemes_from(text: &Rope, from: BufferOffset, to: BufferOffset) -> usize {
    let mut at = from.min(to);
    let mut count = 0;
    while at < to {
        let next = text.next_grapheme_boundary(at);
        if next <= at || next > to {
            break;
        }
        count += 1;
        at = next;
    }
    count
}

/// The folds the pane currently shows, resolved from its projection policy
/// and selection reveals exactly as the Rune view paints them. In
/// `RawSource` this is the identity map.
#[must_use]
pub fn projection(document: &DocumentSession, pane: &PaneState) -> ViewportProjection {
    let reveal = crate::document::effective_reveal_ranges(pane, pane.projection(), None);
    ViewportProjection::new(
        document.text(),
        document.syntax(),
        pane.projection(),
        &reveal,
        None,
    )
}

/// Returns `(line_start, marker_end)` when `off`'s line starts with one or more
/// consecutive permanently folded `BlockMarker` ranges (e.g. `- `, `  - `, `> `).
pub(super) fn leading_block_marker_bounds(
    text: &Rope,
    map: &impl FoldSource,
    off: BufferOffset,
) -> Option<(BufferOffset, BufferOffset)> {
    let line = text.line_range(text.offset_to_point(off).row)?;
    let mut cur = line.start;
    let mut end = None;
    while let Some(fold) = map.fold_at(cur) {
        if fold.kind == pica_editor::FoldKind::BlockMarker && fold.range.start == cur {
            cur = fold.range.end;
            end = Some(cur);
        } else {
            break;
        }
    }
    end.map(|e| (line.start, e))
}

/// Steps one visible grapheme horizontally, avoiding invisible caret traps at
/// the start of permanently folded container markers (`- `, `  - `, `> `).
#[must_use]
pub(crate) fn caret_step_visible(
    text: &Rope,
    map: &impl FoldSource,
    head: BufferOffset,
    direction: Direction,
) -> BufferOffset {
    match direction {
        Direction::Left => {
            let next = caret_step(text, map, head, Direction::Left);
            if let Some((line_start, marker_end)) = leading_block_marker_bounds(text, map, next)
                && next >= line_start
                && next < marker_end
                && head <= marker_end
            {
                if line_start == BufferOffset::ZERO {
                    return head;
                }
                return caret_step(text, map, line_start, Direction::Left);
            }
            next
        }
        Direction::Right => {
            let next = caret_step(text, map, head, Direction::Right);
            if next > head
                && let Some((line_start, marker_end)) = leading_block_marker_bounds(text, map, next)
                && next >= line_start
                && next < marker_end
            {
                return marker_end;
            }
            next
        }
    }
}

/// The position one horizontal motion from `head` reaches, or `None` for a
/// vertical motion.
///
/// The rules match the GPUI editor: WordRight moves to the next word boundary
/// whose span contains a character (never into trailing space), WordLeft
/// symmetrically, and line edges hop out of hidden folds so the caret stays
/// visible.
#[must_use]
pub fn horizontal_target(
    text: &Rope,
    map: &impl FoldSource,
    head: BufferOffset,
    motion: Motion,
) -> Option<BufferOffset> {
    Some(match motion {
        Motion::Left => caret_step_visible(text, map, head, Direction::Left),
        Motion::Right => caret_step_visible(text, map, head, Direction::Right),
        Motion::WordRight => {
            let mut at = head;
            loop {
                at = skip_ascii_spaces_right(text, at);
                let next = text.next_word_boundary(at);
                if next == at || word_chars_between(text, at, next) {
                    break out_of_fold(map, next, Direction::Right);
                }
                at = next;
            }
        }
        Motion::WordLeft => {
            let mut at = head;
            loop {
                at = skip_ascii_spaces_left(text, at);
                let previous = text.prev_word_boundary(at);
                if previous == at || word_chars_between(text, previous, at) {
                    break out_of_fold(map, previous, Direction::Left);
                }
                at = previous;
            }
        }
        Motion::LineStart | Motion::LineEnd => {
            let row = text.line_range(text.offset_to_point(head).row)?;
            if motion == Motion::LineStart {
                if let Some((_, marker_end)) = leading_block_marker_bounds(text, map, row.start) {
                    marker_end
                } else {
                    out_of_fold(map, row.start, Direction::Right)
                }
            } else {
                out_of_fold(map, row.end, Direction::Left)
            }
        }
        Motion::DocStart => BufferOffset::ZERO,
        Motion::DocEnd => text.end(),
        Motion::Up | Motion::Down | Motion::PageUp(_) | Motion::PageDown(_) => return None,
    })
}

/// A position outside any fold it lies strictly inside.
pub(super) fn out_of_fold(
    map: &impl FoldSource,
    offset: BufferOffset,
    direction: Direction,
) -> BufferOffset {
    match map.fold_at(offset) {
        Some(fold) if fold.range.start < offset => match direction {
            Direction::Right => fold.range.end,
            Direction::Left => fold.range.start,
        },
        _ => offset,
    }
}

/// Skips a contiguous run of ASCII spaces/tabs forward from `at` in O(run)
/// without expanding UAX #29 word-boundary context windows over long whitespace runs.
pub(super) fn skip_ascii_spaces_right(text: &Rope, mut at: BufferOffset) -> BufferOffset {
    const CHUNK: usize = 512;
    let end = text.end();
    at = text.clip_offset(at, Bias::Left);
    while at < end {
        let slice_end = text.clip_offset((at + CHUNK).min(end), Bias::Right);
        if slice_end <= at {
            break;
        }
        let slice = text.slice(at..slice_end);
        let bytes = slice.as_bytes();
        let mut n = 0;
        while n < bytes.len() && matches!(bytes[n], b' ' | b'\t') {
            n += 1;
        }
        at += n;
        if n < bytes.len() {
            break;
        }
    }
    at
}

/// Skips a contiguous run of ASCII spaces/tabs backward from `at` in O(run).
pub(super) fn skip_ascii_spaces_left(text: &Rope, mut at: BufferOffset) -> BufferOffset {
    const CHUNK: usize = 512;
    at = text.clip_offset(at, Bias::Right);
    while at > BufferOffset::ZERO {
        let slice_start = text.clip_offset(at.saturating_sub(CHUNK), Bias::Left);
        if slice_start >= at {
            break;
        }
        let slice = text.slice(slice_start..at);
        let bytes = slice.as_bytes();
        let mut n = 0;
        while n < bytes.len() && matches!(bytes[bytes.len() - 1 - n], b' ' | b'\t') {
            n += 1;
        }
        at = at.saturating_sub(n);
        if n < bytes.len() {
            break;
        }
    }
    at
}

/// Whether `from..to` contains an alphanumeric character. Bounded so a long
/// run of symbols costs a fixed slice.
pub(super) fn word_chars_between(text: &Rope, from: BufferOffset, to: BufferOffset) -> bool {
    let (start, end) = (from.min(to), from.max(to));
    let end = end.min(start + WORD_PROBE_LIMIT);
    text.slice(start..end).chars().any(char::is_alphanumeric)
}

/// Moves `steps` logical rows up (`up = true`) or down (`up = false`) from `from`
/// while preserving `goal`. Moving past the first or last row lands on the
/// document start or end.
#[must_use]
pub fn vertical_steps_target(
    text: &Rope,
    from: BufferOffset,
    up: bool,
    steps: usize,
    goal: VerticalGoal,
) -> Option<BufferOffset> {
    let point = text.offset_to_point(from);
    text.line_range(point.row)?;
    let steps = u32::try_from(steps.max(1)).unwrap_or(u32::MAX);
    let target_row = if up {
        point.row.checked_sub(steps)
    } else {
        point.row.checked_add(steps)
    };
    match target_row.and_then(|row| text.line_range(row)) {
        Some(target) => Some(goal.offset_in(text, target.start, target.end)),
        None => Some(if up { BufferOffset::ZERO } else { text.end() }),
    }
}

/// One vertical step from `from`: the row above (`up`) or below it, at
/// `goal`. Moving past the first or last row returns the document start or
/// end rather than staying inside it, like the GPUI editor. `None` only when
/// the caret is past every row.
#[must_use]
pub fn vertical_target(
    text: &Rope,
    from: BufferOffset,
    up: bool,
    goal: VerticalGoal,
) -> Option<BufferOffset> {
    vertical_steps_target(text, from, up, 1, goal)
}

/// Moves `offset` back to the start of the grapheme cluster it falls in.
#[must_use]
pub fn snap_to_grapheme(text: &Rope, offset: BufferOffset) -> BufferOffset {
    let clipped = text.clip_offset(offset, Bias::Left);
    if text.is_grapheme_boundary(clipped) {
        clipped
    } else {
        text.prev_grapheme_boundary(clipped)
    }
}

/// Moves `offset` forward to the end of the grapheme cluster it falls in.
#[must_use]
pub fn snap_to_grapheme_ceil(text: &Rope, offset: BufferOffset) -> BufferOffset {
    let clipped = text.clip_offset(offset, Bias::Right);
    if text.is_grapheme_boundary(clipped) {
        clipped
    } else {
        text.next_grapheme_boundary(clipped)
    }
}

/// Snaps `offset` to the nearest extended grapheme cluster boundary in `text`
/// (preferring the cluster start on ties). Never lands inside a multi-byte
/// UTF-8 scalar, combining sequence, ZWJ/flag emoji, or between `\r` and `\n`.
#[must_use]
pub fn snap_to_nearest_grapheme(text: &Rope, offset: BufferOffset) -> BufferOffset {
    let clamped = BufferOffset::new(offset.get().min(text.len()));
    if text.is_grapheme_boundary(clamped) {
        return clamped;
    }
    let floor = snap_to_grapheme(text, clamped);
    let ceil = snap_to_grapheme_ceil(text, clamped);
    if clamped.get().saturating_sub(floor.get()) <= ceil.get().saturating_sub(clamped.get()) {
        floor
    } else {
        ceil
    }
}

/// The selection one motion produces from `selection`.
///
/// Without `extend`, Left/Right on a non-empty selection collapse to its near
/// edge; vertical steps land on grapheme boundaries. With `extend`, the anchor
/// stays fixed.
#[must_use]
pub fn moved_selection(
    text: &Rope,
    map: &impl FoldSource,
    selection: Selection,
    motion: Motion,
    extend: bool,
    goal: VerticalGoal,
) -> Selection {
    let head = match motion {
        Motion::Left | Motion::Right if !extend && !selection.is_empty() => {
            if motion == Motion::Left {
                selection.start()
            } else {
                selection.end()
            }
        }
        Motion::Up | Motion::Down => {
            let target = vertical_target(text, selection.head, motion == Motion::Up, goal)
                .unwrap_or(selection.head);
            let mut snapped = snap_to_grapheme(text, target);
            if let Some((_, marker_end)) = leading_block_marker_bounds(text, map, snapped)
                && snapped < marker_end
            {
                snapped = marker_end;
            }
            snapped
        }
        Motion::PageUp(lines) => {
            let target = vertical_steps_target(text, selection.head, true, lines, goal)
                .unwrap_or(selection.head);
            let mut snapped = snap_to_grapheme(text, target);
            if let Some((_, marker_end)) = leading_block_marker_bounds(text, map, snapped)
                && snapped < marker_end
            {
                snapped = marker_end;
            }
            snapped
        }
        Motion::PageDown(lines) => {
            let target = vertical_steps_target(text, selection.head, false, lines, goal)
                .unwrap_or(selection.head);
            let mut snapped = snap_to_grapheme(text, target);
            if let Some((_, marker_end)) = leading_block_marker_bounds(text, map, snapped)
                && snapped < marker_end
            {
                snapped = marker_end;
            }
            snapped
        }
        motion => horizontal_target(text, map, selection.head, motion).unwrap_or(selection.head),
    };
    if extend {
        Selection::new(selection.anchor, head)
    } else {
        Selection::caret(head)
    }
}

// ── Visual-row vertical motion ──────────────────────────────────────────────
//
// Up/Down aim at the wrap layout Rune actually paints. The renderer resolves
// the caret into one leaf's inline box (`crate::view::EDITOR_CARET`), so its
// window rect is the caret's measured position; probing the target row's byte
// at the remembered column (`Tx::text_offset_at`) gives a real-layout landing
// point without guessing glyph widths. Both reads are pick reads against the
// last presented frame, so a move lands within two frames of the key press.
