//! Rune-side caret motion and cross-block editing over Pica coordinates.
//!
//! Every position here is a [`BufferOffset`] into the
//! [`DocumentSession`]'s `Rope`; nothing owns text, parses Markdown or assumes
//! glyph widths. Horizontal steps use the core's UAX #29 grapheme,
//! word-boundary and fold-aware helpers, so CJK, family emoji and combining
//! marks move as whole clusters and folded live-preview delimiters are never
//! landed inside.
//!
//! # Vertical motion
//!
//! Up/Down move over the Rune wrap layout's *visual rows*, not logical rows.
//! The renderer resolves the caret into one leaf's inline box
//! (`crate::view::EDITOR_CARET`), so a `Tx::read_layout` pick read yields the
//! caret's measured window position, and `Tx::text_offset_at` probes the byte
//! at the remembered column in the target row. The landing maps back through
//! the same display map the renderer built. The remembered column is a
//! window-x coordinate, so proportional fonts and wrapped paragraphs keep a
//! true visual column; both reads are pick reads against the last presented
//! frame, so a move lands within two frames of the key press. When measured
//! layout cannot serve the move — IME composition, multiple carets, a caret
//! past the last painted leaf, or a failed read — the logical-row path
//! ([`vertical_target`], [`VerticalGoal`]) remains the fallback: rows come
//! from [`Rope::line_range`] (which excludes a `\r\n` or `\n` terminator) and
//! the goal is a grapheme column. Moving past the first or last visual row
//! goes to the document start or end, like the logical path. Paging stays
//! with Rune's scroll view: `PageUp`/`PageDown` scroll without moving the
//! caret, as they do in a platform text field.
//!
//! # Host integration
//!
//! * `WindowState::vertical_goal` stores the goal between key presses.
//!   [`WindowViewMut::apply_key_motion`] reads and rewrites it, and captures
//!   it from the caret when the stored goal does not belong to the current
//!   caret. [`WindowViewMut::clear_vertical_goal`] forgets it after edits and
//!   horizontal motion.
//! * `input.rs` maps the keys to the same motions `pica-ui` binds:
//!   Left/Right, Up/Down, Home/End, Option+Left/Right (Ctrl off macOS) for
//!   words, Cmd+Up/Down (Ctrl+Home/End off macOS) for the document edges and
//!   Cmd+Left/Right on macOS for the row edges. Shift extends the selection.
//! * Motion keys are claimed whenever the editor element has focus, even at a
//!   document or row boundary where nothing moves, so Rune's focus ring and
//!   page scrolling never react to a key meant for the caret.
//!
//! [`WindowViewMut`]: crate::state::WindowViewMut

use std::cell::RefCell;
use std::collections::VecDeque;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::rc::Rc;

use pica_buffer::{Bias, BufferOffset, Revision, Rope, Selection, SelectionSet, TextSource};
use pica_editor::{
    Direction, DocumentSession, FoldSource, PaneId, PaneState, ProjectionPolicy,
    ViewportProjection, caret_step,
};
use pica_workspace::DocumentId;
use rune::Tx;

use crate::state::{WindowHost, WindowView, WindowViewMut, WorkbenchRead};

/// The farthest bytes copied while probing for word characters.
const WORD_PROBE_LIMIT: usize = 4 * 1024;

/// Maximum consecutive virtual scroll/skip hops per visual Up/Down move
/// (mirrors Rune's `caret_browse::pending::MAX_SEEK_HOPS = 8`), handling
/// estimated-vs-measured height adjustments and consecutive non-text blocks
/// without risking infinite loops.
const MAX_SEEK_HOPS: u8 = 8;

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
fn leading_block_marker_bounds(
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
fn out_of_fold(map: &impl FoldSource, offset: BufferOffset, direction: Direction) -> BufferOffset {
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
fn skip_ascii_spaces_right(text: &Rope, mut at: BufferOffset) -> BufferOffset {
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
fn skip_ascii_spaces_left(text: &Rope, mut at: BufferOffset) -> BufferOffset {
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
fn word_chars_between(text: &Rope, from: BufferOffset, to: BufferOffset) -> bool {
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

/// Per-window remembered logical vertical goals across consecutive
/// `Up`/`Down`/`PageUp`/`PageDown` steps, retaining one independent column per
/// caret and scoped to the owning document and pane.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct VerticalGoalState {
    document: DocumentId,
    pane: PaneId,
    dock_slot: crate::dock::PaneSlotId,
    goals: Vec<VerticalGoal>,
}

/// Per-window remembered visual column (`window_x`) across consecutive measured
/// `Up`/`Down` steps, scoped to the exact document, pane, projection, revision,
/// layout geometry, and primary caret offset.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct VisualGoal {
    /// Measured window-x coordinate of the goal column.
    pub(crate) x: f32,
    /// Document this visual goal was measured in.
    pub(crate) document: DocumentId,
    /// Pane this visual goal was measured in.
    pub(crate) pane: PaneId,
    /// Dock slot focused when this visual goal was measured.
    pub(crate) dock_slot: crate::dock::PaneSlotId,
    /// Projection policy (`RawSource` / `LiveWysiwyg` / `Reading`) active when measured.
    pub(crate) projection: ProjectionPolicy,
    /// Text revision active when measured.
    pub(crate) revision: Revision,
    /// Primary caret offset this goal belongs to.
    pub(crate) head: BufferOffset,
    /// Deterministic fingerprint of typography, scale, viewport width, and style.
    pub(crate) layout_fingerprint: u64,
}

impl VisualGoal {
    /// Returns `true` when this goal still matches the active visual context.
    fn matches(&self, fence: &VisualFence, head: BufferOffset) -> bool {
        self.document == fence.document
            && self.pane == fence.pane
            && self.dock_slot == fence.dock_slot
            && self.projection == fence.projection
            && self.revision == fence.revision
            && self.layout_fingerprint == fence.layout_fingerprint
            && self.head == head
    }
}

/// Maximum queued vertical keypresses buffered behind an in-flight visual pick read.
const MAX_QUEUED_VISUAL_STEPS: usize = 64;

/// One queued vertical key step waiting for the active visual pick read to land.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct QueuedVisualStep {
    pub(crate) up: bool,
    pub(crate) extend: bool,
}

/// Coordinates in-flight async visual Up/Down pick reads so rapid consecutive
/// keypresses queue sequentially on the updated caret instead of racing on the
/// same `prep.head` and being silently dropped.
#[derive(Clone, Debug, Default)]
pub(crate) struct VisualMotionQueue {
    /// Active flight generation and `(document, pane, projection, revision)` key.
    in_flight: Option<(u64, DocumentId, PaneId, ProjectionPolicy, Revision)>,
    next_gen: u64,
    pending: VecDeque<QueuedVisualStep>,
}

impl VisualMotionQueue {
    /// Cancels any active flight and discards pending vertical steps.
    pub(crate) fn cancel(&mut self) {
        self.in_flight = None;
        self.next_gen = self.next_gen.wrapping_add(1);
        self.pending.clear();
    }

    fn is_in_flight_for(
        &self,
        document: DocumentId,
        pane: PaneId,
        projection: ProjectionPolicy,
        revision: Revision,
    ) -> bool {
        matches!(
            self.in_flight,
            Some((_, d, p, proj, rev))
                if d == document && p == pane && proj == projection && rev == revision
        )
    }

    fn begin(
        &mut self,
        document: DocumentId,
        pane: PaneId,
        projection: ProjectionPolicy,
        revision: Revision,
    ) -> u64 {
        self.next_gen = self.next_gen.wrapping_add(1);
        let flight = self.next_gen;
        self.in_flight = Some((flight, document, pane, projection, revision));
        flight
    }

    fn enqueue(&mut self, up: bool, extend: bool) {
        if self.pending.len() < MAX_QUEUED_VISUAL_STEPS {
            self.pending.push_back(QueuedVisualStep { up, extend });
        }
    }

    fn finish_and_pop(
        &mut self,
        flight_gen: u64,
        drop_direction: Option<bool>,
    ) -> Option<QueuedVisualStep> {
        if !matches!(self.in_flight, Some((g, ..)) if g == flight_gen) {
            return None;
        }
        self.in_flight = None;
        if let Some(dir) = drop_direction {
            while self.pending.front().is_some_and(|s| s.up == dir) {
                self.pending.pop_front();
            }
        }
        self.pending.pop_front()
    }

    fn abort_if_matching(&mut self, flight_gen: u64) {
        if matches!(self.in_flight, Some((g, ..)) if g == flight_gen) {
            self.in_flight = None;
            self.pending.clear();
        }
    }
}

/// One contiguous non-omitted run slice in a leaf's rendered text, mapping
/// leaf-local rendered UTF-8 bytes `[rendered_start, rendered_start + len)` to
/// source `BufferOffset` range `[buffer_start, buffer_start + len)`.
#[derive(Clone, Debug, PartialEq, Eq)]
struct RenderedSegment {
    rendered_start: usize,
    rendered_len: usize,
    buffer_start: BufferOffset,
    buffer_end: BufferOffset,
    identity: bool,
}

/// A leaf's presentation identity for visual motion: its element key, optional
/// virtualized row key, rendered-to-source segment table, and line height.
#[derive(Clone)]
struct VisualLeaf {
    /// Top-level block index for document blocks, or `None` for the synthetic trailing line.
    block_index: Option<usize>,
    /// The `leaf-b{block}-{leaf}` (or trailing caret) key the view painted it with.
    key: String,
    /// The focused-pane `El::virtual_rows` row key when the document is virtualized.
    vrow_key: Option<String>,
    /// Non-omitted rendered runs in presentation order (skipping ready inline math
    /// and unrevealed footnote widgets just like `leaf_display` and `pointer::resolve`).
    segments: Vec<RenderedSegment>,
    /// Total rendered UTF-8 bytes handed to Rune; probes clamp to this.
    rendered_len: usize,
    /// Source offset used when a leaf has zero rendered text bytes (empty line,
    /// trailing empty line, or widget-only inline-math leaf).
    fallback_buffer: BufferOffset,
    /// Line box height in points from the leaf's active `TextStyle::line_px()`.
    line_px: f32,
    /// Minimum number of visual rows from explicit hard newlines inside this leaf (`>= 1`).
    hard_lines: usize,
    /// `true` for decorative non-text blocks in rendered modes (e.g. Live `ThematicBreak`
    /// hairline) that multi-hop vertical seeking should skip across while keeping `goal_x`.
    non_text_island: bool,
}

impl VisualLeaf {
    /// Converts a Rune leaf-local rendered UTF-8 byte offset back to a source
    /// [`BufferOffset`] on a valid grapheme boundary.
    fn rendered_to_buffer(&self, text: &Rope, rendered_byte: usize) -> BufferOffset {
        let local = rendered_byte.min(self.rendered_len);
        for seg in &self.segments {
            let end = seg.rendered_start + seg.rendered_len;
            if local <= end {
                let raw = if seg.identity {
                    let delta = local
                        .saturating_sub(seg.rendered_start)
                        .min(seg.rendered_len);
                    BufferOffset::new(seg.buffer_start.get() + delta)
                } else {
                    let mid = seg.rendered_start + (seg.rendered_len / 2);
                    if local <= mid {
                        seg.buffer_start
                    } else {
                        seg.buffer_end
                    }
                };
                return snap_to_grapheme(text, raw);
            }
        }
        snap_to_grapheme(text, self.fallback_buffer)
    }
}

/// Lifecycle fence captured synchronously when an async visual motion starts and
/// verified in every callback and fallback branch so stale reads can never mutate
/// a newly focused window, document, split pane, projection, or edited revision.
#[derive(Clone, PartialEq, Eq)]
struct VisualFence {
    /// Originating Rune window key.
    window_key: String,
    /// Active document at key-press time.
    document: DocumentId,
    /// Active pane at key-press time.
    pane: PaneId,
    /// Active dock slot at key-press time.
    dock_slot: crate::dock::PaneSlotId,
    /// Active projection policy at key-press time.
    projection: ProjectionPolicy,
    /// Document text revision at key-press time.
    revision: Revision,
    /// Layout/typography/viewport fingerprint at key-press time.
    layout_fingerprint: u64,
}

/// What the key handler learns synchronously, before any pick read.
#[derive(Clone)]
struct VisualPrep {
    /// Full context fence verified in every async callback and fallback.
    fence: VisualFence,
    /// `true` for Up, `false` for Down.
    up: bool,
    /// Whether the selection anchor stays (Shift).
    extend: bool,
    /// The primary anchor, kept when `extend` holds.
    anchor: BufferOffset,
    /// The primary head at key time. Landing re-checks it: a newer key press
    /// or pointer hit that moved the caret while the reads were in flight
    /// makes this move stale, and the stale move must not clobber it.
    head: BufferOffset,
    /// The remembered column when it still belongs to this exact context and caret.
    goal: Option<f32>,
    /// Measured visual line midpoint when the caret sits at a soft-wrap boundary
    /// with [`crate::state::CaretAffinity::Upstream`].
    upstream_row_y: Option<f32>,
    /// The leaf that presents the caret.
    leaf: VisualLeaf,
    /// The leaf visually above, when any.
    previous: Option<VisualLeaf>,
    /// The leaf visually below, when any.
    next: Option<VisualLeaf>,
    /// Number of multi-hop virtual scroll / non-text skip rounds attempted so far (`<= MAX_SEEK_HOPS`).
    seek_hops: u8,
    /// Virtual row key already scrolled into view for the current seek candidate so
    /// an unmounted leaf inside a mounted non-text row advances to the next block.
    seek_scrolled_vrow: Option<String>,
    /// Generation token linking this flight back to [`VisualMotionQueue`].
    flight_gen: u64,
}

/// How the synchronous preparation decided to serve the key.
enum VisualOutcome {
    /// No active document: the key is not ours to claim.
    NoDocument,
    /// Measured layout cannot serve this move (multiple carets or a caret past
    /// the last painted leaf): logical rows take over.
    Legacy,
    /// Ready to queue the layout reads. Boxed so the outcome variants stay
    /// small while the prep carries the neighbour leaves.
    Prepared(Box<VisualPrep>),
}

/// Adaptive micro-step context for same-leaf vertical probes across
/// variable-height lines (e.g. a wrapped line containing tall inline math).
#[derive(Clone, Copy)]
struct AdaptiveProbe {
    leaf_rect: [f32; 4],
    step_px: f32,
    attempts: u8,
}

/// One probe step: queue this point, reveal an unmounted virtualized neighbour,
/// or skip the probe for an already-known target.
enum Probe {
    /// Queue `text_offset_at` at this point in this leaf's text.
    At {
        /// The leaf to probe.
        leaf: VisualLeaf,
        /// Window-x of the goal column.
        x: f32,
        /// Window-y of the target row's middle.
        y: f32,
        /// Present for same-leaf vertical probes so variable-height lines can
        /// micro-step if the initial probe lands back on the starting line.
        adaptive: Option<AdaptiveProbe>,
    },
    /// The target neighbour exists logically but is not mounted (e.g. past
    /// virtualized overscan or non-leaf island): reveal/re-measure or fall back.
    UnmountedNeighbour(VisualLeaf),
    /// No probe needed: the target is already known.
    Resolved(VisualTarget),
}

/// The probe-resolved target of one visual step.
enum VisualTarget {
    /// Land at this rendered UTF-8 byte inside this leaf.
    Byte(VisualLeaf, usize),
    /// Land directly at a resolved buffer offset (e.g. a 2D table cell matched by `goal_x`),
    /// along with its optional virtual row key for scroll-reveal.
    Buffer(BufferOffset, Option<String>),
    /// No visual row lies in this direction: the move goes to the document
    /// start (Up) or end (Down), like the logical fallback and platform
    /// text fields.
    Edge,
}

/// The rects `read_layout` returns for the caret and the probe candidates;
/// the last pending read resolves the probe.
#[derive(Default)]
struct Geometry {
    caret: Option<[f32; 4]>,
    leaf: Option<[f32; 4]>,
    previous: Option<[f32; 4]>,
    next: Option<[f32; 4]>,
    pending: usize,
}

/// Which rect a queued `read_layout` fills.
#[derive(Clone, Copy)]
enum Slot {
    Caret,
    Leaf,
    Previous,
    Next,
}

/// Computes a deterministic fingerprint of horizontal layout geometry and
/// typography so font, size, letter-spacing, page width, scale, or split-pane
/// width changes invalidate any cached visual `goal_x`.
fn visual_layout_fingerprint(state: &impl WorkbenchRead) -> u64 {
    let window = state.window();
    let mut hasher = DefaultHasher::new();
    window.display_scale.to_bits().hash(&mut hasher);
    window
        .editor_scroll_rect
        .map(|r| (r[0].to_bits(), r[2].to_bits()))
        .hash(&mut hasher);
    window
        .last_window_size
        .map(|s| s[0].to_bits())
        .hash(&mut hasher);
    window.sub.dock.active_pane.hash(&mut hasher);
    window.settings_panel.with_applied(|settings| {
        let t = &settings.typography;
        t.font_size.to_bits().hash(&mut hasher);
        t.line_height.to_bits().hash(&mut hasher);
        t.paragraph_spacing.to_bits().hash(&mut hasher);
        t.leaf_spacing.to_bits().hash(&mut hasher);
        t.letter_spacing.to_bits().hash(&mut hasher);
        t.page_margin.to_bits().hash(&mut hasher);
        t.max_line_width.to_bits().hash(&mut hasher);
        t.font_family.hash(&mut hasher);
        t.mono_font_family.hash(&mut hasher);
    });
    let sheet = crate::settings_host::applied_stylesheet(state, window.last_system_dark.get());
    let theme = crate::settings_host::applied_theme(state, window.last_system_dark.get());
    theme.source.size.to_bits().hash(&mut hasher);
    theme.source.line_px().to_bits().hash(&mut hasher);
    sheet.paragraph.font.size.to_bits().hash(&mut hasher);
    sheet.paragraph.font.line_px().to_bits().hash(&mut hasher);
    sheet.heading(1).font.size.to_bits().hash(&mut hasher);
    sheet.heading(1).font.line_px().to_bits().hash(&mut hasher);
    sheet.code_block.font.size.to_bits().hash(&mut hasher);
    sheet.quote.font.size.to_bits().hash(&mut hasher);
    hasher.finish()
}

/// Builds a [`VisualLeaf`] for a projected `LeafSnapshot`, omitting ready inline
/// math and unrevealed footnote spans identically to `leaf_display` and
/// `pointer::resolve`.
#[allow(clippy::too_many_arguments)]
fn build_visual_leaf<S: WindowHost>(
    state: &S,
    document: &DocumentSession,
    id: DocumentId,
    block_index: usize,
    block_count: usize,
    leaf: &crate::document::LeafSnapshot,
    policy: ProjectionPolicy,
    reveal: &[Range<BufferOffset>],
    math_enabled: bool,
    theme: crate::theme::WorkbenchTheme,
    sheet: &crate::layout_engine::DocumentStyleSheet,
    scale: f32,
) -> VisualLeaf {
    let is_live = policy.is_rendered();
    let in_quote = leaf
        .containers
        .iter()
        .any(|c| matches!(c, pica_editor::Container::Quote));
    let line_px = if !is_live {
        theme.source.line_px()
    } else {
        match leaf.kind {
            pica_editor::LeafKind::Heading { level } => sheet.heading(level).font.line_px(),
            pica_editor::LeafKind::CodeBlock { .. }
            | pica_editor::LeafKind::Frontmatter
            | pica_editor::LeafKind::HtmlBlock => sheet.code_block.font.line_px(),
            pica_editor::LeafKind::Paragraph if in_quote => sheet.quote.font.line_px(),
            _ => sheet.paragraph.font.line_px(),
        }
    };
    let omitted = crate::pointer::omitted_inline_spans_for_leaf(
        state,
        document,
        block_index,
        leaf,
        policy,
        reveal,
        math_enabled,
        sheet,
        scale,
    );
    let inline_annotations = if is_live
        && !matches!(
            leaf.kind,
            pica_editor::LeafKind::CodeBlock { .. }
                | pica_editor::LeafKind::MathBlock
                | pica_editor::LeafKind::Frontmatter
                | pica_editor::LeafKind::HtmlBlock
                | pica_editor::LeafKind::Table
                | pica_editor::LeafKind::Blank
        ) {
        let ann = crate::view::collect_inline_rich_annotations(
            document.syntax(),
            document.text(),
            block_index,
            &leaf.range,
            reveal,
            policy.is_read_only(),
        );
        (!ann.replacements.is_empty()).then_some(ann)
    } else {
        None
    };
    let mut segments = Vec::with_capacity(leaf.runs.len());
    let mut rendered_len = 0usize;
    let mut hard_newlines = 0usize;
    for run in &leaf.runs {
        if omitted
            .iter()
            .any(|m| m.start <= run.range.start && run.range.end <= m.end)
        {
            continue;
        }
        if let Some(ann) = inline_annotations.as_ref()
            && let Some(proj) = crate::view::RunProjection::build(
                &run.range,
                &run.text,
                rendered_len,
                &ann.replacements,
            )
        {
            hard_newlines += proj
                .rendered_text
                .as_bytes()
                .iter()
                .filter(|&&b| b == b'\n')
                .count();
            for piece in proj.pieces {
                match piece {
                    crate::view::ProjectedPiece::Identity { src, dst } => {
                        segments.push(RenderedSegment {
                            rendered_start: dst.start,
                            rendered_len: dst.len(),
                            buffer_start: src.start,
                            buffer_end: src.end,
                            identity: true,
                        });
                    }
                    crate::view::ProjectedPiece::Replaced { src, dst } => {
                        if dst.start < dst.end {
                            segments.push(RenderedSegment {
                                rendered_start: dst.start,
                                rendered_len: dst.len(),
                                buffer_start: src.start,
                                buffer_end: src.end,
                                identity: false,
                            });
                        }
                    }
                }
            }
            rendered_len = proj.rendered_range.end;
            continue;
        }
        let len = run.text.len();
        hard_newlines += run.text.as_bytes().iter().filter(|&&b| b == b'\n').count();
        segments.push(RenderedSegment {
            rendered_start: rendered_len,
            rendered_len: len,
            buffer_start: run.range.start,
            buffer_end: run.range.end,
            identity: true,
        });
        rendered_len += len;
    }
    let non_text_island = is_live
        && ((matches!(leaf.kind, pica_editor::LeafKind::ThematicBreak)
            && !crate::document::leaf_touches_reveal(&leaf.range, document.text(), reveal))
            || (matches!(
                leaf.kind,
                pica_editor::LeafKind::Definition | pica_editor::LeafKind::HtmlBlock
            ) && leaf.runs.is_empty()));
    VisualLeaf {
        block_index: Some(block_index),
        key: crate::document::indexed_leaf_key(block_index, leaf.index),
        vrow_key: crate::view::virtual_row_key(id, block_index, block_count),
        segments,
        rendered_len,
        fallback_buffer: leaf.content_range.start,
        line_px,
        hard_lines: hard_newlines + 1,
        non_text_island,
    }
}

/// Builds the synthetic trailing empty line leaf presented after a final newline
/// (or in an empty document).
fn build_trailing_visual_leaf(
    id: DocumentId,
    block_count: usize,
    text_end: BufferOffset,
    policy: ProjectionPolicy,
    theme: crate::theme::WorkbenchTheme,
    sheet: &crate::layout_engine::DocumentStyleSheet,
) -> VisualLeaf {
    let trailing_line_px = if !policy.is_rendered() {
        theme.source.line_px()
    } else {
        sheet.paragraph.font.line_px()
    };
    VisualLeaf {
        block_index: None,
        key: crate::view::TRAILING_CARET_KEY.to_owned(),
        vrow_key: crate::view::virtual_row_key(id, block_count, block_count),
        segments: Vec::new(),
        rendered_len: 0,
        fallback_buffer: text_end,
        line_px: trailing_line_px,
        hard_lines: 1,
        non_text_island: false,
    }
}

/// Moves Up/Down by the wrap layout's visual rows through Rune pick reads.
///
/// `input.rs` routes unmodified Up/Down here before the window handler. The
/// key is claimed (returns `true`) whenever the editor owns it, even when the
/// caret cannot move, so Rune's focus ring and page scrolling never react.
/// `false` means a Rune text field has focus or there is no active document.
pub(crate) fn visual_key_motion<S: WindowHost>(
    state: &mut S,
    up: bool,
    extend: bool,
    tx: &mut Tx,
) -> bool {
    if tx.text_focused() {
        return false;
    }
    let key = S::event_key(tx).to_owned();
    let has_marked = state.view(Some(&key)).and_then(|view| {
        let id = view.active_document()?;
        let (_, pane) = view.document_and_pane(id)?;
        Some(pane.marked_range().is_some())
    });
    match has_marked {
        None => return false,
        Some(true) => {
            // IME composition owns the caret; cancel like every cursor command.
            state.route(&key, |window| window.ime_cancel());
            return true;
        }
        Some(false) => {}
    }
    let queued = state
        .route(&key, |window| {
            let id = window.active_document()?;
            let pane_id = window.window.active_pane_id(id)?;
            let (doc, pane) = window.document_and_pane(id)?;
            if window.window.visual_motion_queue.is_in_flight_for(
                id,
                pane_id,
                pane.projection(),
                doc.revision(),
            ) {
                window.window.visual_motion_queue.enqueue(up, extend);
                return Some(true);
            }
            window.window.visual_motion_queue.cancel();
            Some(false)
        })
        .flatten();
    match queued {
        None => return false,
        Some(true) => return true,
        Some(false) => {}
    }
    start_visual_step(state, &key, up, extend, tx)
}

fn start_visual_step<S: WindowHost>(
    state: &mut S,
    key: &str,
    up: bool,
    extend: bool,
    tx: &mut Tx,
) -> bool {
    let flight_gen = state
        .route(key, |window| {
            let id = window.active_document()?;
            let pane_id = window.window.active_pane_id(id)?;
            let (doc, pane) = window.document_and_pane(id)?;
            Some(window.window.visual_motion_queue.begin(
                id,
                pane_id,
                pane.projection(),
                doc.revision(),
            ))
        })
        .flatten();
    let Some(flight_gen) = flight_gen else {
        return false;
    };
    let outcome = {
        let Some(view) = state.view(Some(key)) else {
            state.route(key, |w| {
                w.window.visual_motion_queue.abort_if_matching(flight_gen)
            });
            return false;
        };
        prepare_visual(state, &view, key, up, extend)
    };
    match outcome {
        VisualOutcome::NoDocument => {
            state.route(key, |w| {
                w.window.visual_motion_queue.abort_if_matching(flight_gen)
            });
            false
        }
        VisualOutcome::Legacy => {
            legacy_visual::<S>(state, up, extend, tx);
            let next_step = state
                .route(key, |w| {
                    w.window
                        .visual_motion_queue
                        .finish_and_pop(flight_gen, None)
                })
                .flatten();
            if let Some(step) = next_step {
                let _ = start_visual_step(state, key, step.up, step.extend, tx);
            }
            true
        }
        VisualOutcome::Prepared(mut prep) => {
            prep.flight_gen = flight_gen;
            queue_geometry::<S>(tx, *prep);
            true
        }
    }
}

/// The synchronous half: snapshot ONLY the caret's leaf and its immediate
/// neighbours (O(1) blocks — never projecting the full document) with the
/// exact inline-math/footnote omissions and context fence of the presented frame.
fn prepare_visual<S: WindowHost>(
    state: &S,
    view: &WindowView<'_>,
    window_key: &str,
    up: bool,
    extend: bool,
) -> VisualOutcome {
    let Some(id) = view.active_document() else {
        return VisualOutcome::NoDocument;
    };
    let Some(pane_id) = view.window.active_pane_id(id) else {
        return VisualOutcome::NoDocument;
    };
    let Some((document, pane)) = view.document_and_pane(id) else {
        return VisualOutcome::NoDocument;
    };
    let selections = pane.selections();
    if selections.selections().len() > 1 {
        // One measured column per caret is not meaningful; logical rows are.
        return VisualOutcome::Legacy;
    }
    let primary = selections.primary();
    let policy = pane.projection();
    let revision = document.revision();
    let text_end = document.text().end();
    let layout_fingerprint = visual_layout_fingerprint(view);
    let fence = VisualFence {
        window_key: window_key.to_owned(),
        document: id,
        pane: pane_id,
        dock_slot: view.window.sub.dock.active_pane,
        projection: policy,
        revision,
        layout_fingerprint,
    };
    let goal = view
        .window
        .visual_goal
        .filter(|g| g.matches(&fence, primary.head))
        .map(|g| g.x);
    let trailing_empty_line = crate::document::has_trailing_empty_line(document.text(), policy);
    let reveal = crate::document::effective_reveal_ranges(pane, policy, None);
    let vp = ViewportProjection::new(document.text(), document.syntax(), policy, &reveal, None);
    let system_dark = view.window.last_system_dark.get();
    let theme = crate::settings_host::applied_theme(view, system_dark);
    let sheet = crate::settings_host::applied_stylesheet(view, system_dark);
    let scale = view.window.display_scale.max(1.0);
    let math_enabled = view.window.settings_panel.with_applied(|s| {
        s.plugins
            .enabled(pica_workbench::plugins::ids::MATH_PREVIEW)
    });
    let block_count = document.syntax().top_level_count();

    let project_leaf = |block_index: usize, leaf: &crate::document::LeafSnapshot| -> VisualLeaf {
        build_visual_leaf(
            state,
            document,
            id,
            block_index,
            block_count,
            leaf,
            policy,
            &reveal,
            math_enabled,
            theme,
            &sheet,
            scale,
        )
    };

    let find_prev_leaf = |before_block: usize| -> Option<VisualLeaf> {
        let mut idx = before_block;
        while idx > 0 {
            idx -= 1;
            if let Some(block) = crate::document::block_snapshot_projected(document, &vp, idx)
                && let Some(last_leaf) = block.leaves.last()
            {
                return Some(project_leaf(block.index, last_leaf));
            }
        }
        None
    };

    let find_next_leaf = |after_block: usize| -> Option<VisualLeaf> {
        let mut idx = after_block + 1;
        while idx < block_count {
            if let Some(block) = crate::document::block_snapshot_projected(document, &vp, idx)
                && let Some(first_leaf) = block.leaves.first()
            {
                return Some(project_leaf(block.index, first_leaf));
            }
            idx += 1;
        }
        trailing_empty_line
            .then(|| build_trailing_visual_leaf(id, block_count, text_end, policy, theme, &sheet))
    };

    let (leaf, previous, next) = if block_count == 0
        || (trailing_empty_line && primary.head == text_end)
    {
        let trailing = build_trailing_visual_leaf(id, block_count, text_end, policy, theme, &sheet);
        let prev = find_prev_leaf(block_count);
        (trailing, prev, None)
    } else {
        let Some(caret_block_idx) = document.syntax().top_level_index_at(primary.head) else {
            return VisualOutcome::Legacy;
        };
        let Some(caret_block) = crate::document::block_snapshot_projected_for_caret(
            document,
            &vp,
            caret_block_idx,
            Some(primary.head),
        ) else {
            return VisualOutcome::Legacy;
        };
        if caret_block.leaves.is_empty() {
            return VisualOutcome::Legacy;
        }
        // Match the renderer's exact caret-to-leaf assignment (`view/blocks.rs`).
        let mut prev_buf_end = if caret_block_idx == 0 {
            BufferOffset::ZERO
        } else {
            document
                .syntax()
                .top_level_range(caret_block_idx - 1)
                .map_or(BufferOffset::ZERO, |r| r.end)
        };
        let leaf_count = caret_block.leaves.len();
        let mut caret_leaf_idx = None;
        for (leaf_idx, candidate) in caret_block.leaves.iter().enumerate() {
            let leaf_upper = if leaf_idx + 1 == leaf_count {
                candidate.range.end.max(caret_block.range.end)
            } else {
                candidate.range.end
            };
            let is_final_leaf = leaf_upper == text_end && !trailing_empty_line;
            if primary.head >= prev_buf_end
                && (primary.head < leaf_upper || (is_final_leaf && primary.head == leaf_upper))
            {
                caret_leaf_idx = Some(leaf_idx);
                break;
            }
            prev_buf_end = leaf_upper;
        }
        let Some(leaf_idx) = caret_leaf_idx else {
            return VisualOutcome::Legacy;
        };
        let current = project_leaf(caret_block.index, &caret_block.leaves[leaf_idx]);
        let prev = if leaf_idx > 0 {
            Some(project_leaf(
                caret_block.index,
                &caret_block.leaves[leaf_idx - 1],
            ))
        } else {
            find_prev_leaf(caret_block_idx)
        };
        let next = if leaf_idx + 1 < leaf_count {
            Some(project_leaf(
                caret_block.index,
                &caret_block.leaves[leaf_idx + 1],
            ))
        } else {
            find_next_leaf(caret_block_idx)
        };
        (current, prev, next)
    };

    let upstream_row_y = view
        .window
        .caret_affinity
        .filter(|a| {
            a.affinity == crate::state::CaretAffinity::Upstream
                && a.document == id
                && a.pane == pane_id
                && a.revision == revision
                && a.head == primary.head
        })
        .map(|a| a.upstream_row_y);

    VisualOutcome::Prepared(Box::new(VisualPrep {
        fence,
        up,
        extend,
        anchor: primary.anchor,
        head: primary.head,
        goal,
        upstream_row_y,
        leaf,
        previous,
        next,
        seek_hops: 0,
        seek_scrolled_vrow: None,
        flight_gen: 0,
    }))
}

/// Validates that the originating window, document, pane, dock slot, projection,
/// revision, layout geometry, IME state, and primary selection still match `prep`.
fn fence_matches(window: &WindowViewMut<'_>, window_key: &str, prep: &VisualPrep) -> bool {
    if window_key != prep.fence.window_key {
        return false;
    }
    if window.active_document() != Some(prep.fence.document) {
        return false;
    }
    if window.window.sub.dock.active_pane != prep.fence.dock_slot {
        return false;
    }
    if window.window.active_pane_id(prep.fence.document) != Some(prep.fence.pane) {
        return false;
    }
    let Some((document, pane)) = window.document_and_pane(prep.fence.document) else {
        return false;
    };
    if pane.projection() != prep.fence.projection
        || document.revision() != prep.fence.revision
        || pane.marked_range().is_some()
        || visual_layout_fingerprint(window) != prep.fence.layout_fingerprint
    {
        return false;
    }
    let selections = pane.selections();
    if selections.selections().len() != 1 {
        return false;
    }
    let primary = selections.primary();
    primary.head == prep.head && (!prep.extend || primary.anchor == prep.anchor)
}

/// Queues the rect reads for the caret and every probe candidate. The reads
/// run in one batch on the next frame; the last one to return resolves the
/// probe, which runs on the frame after.
fn queue_geometry<S: WindowHost>(tx: &mut Tx, prep: VisualPrep) {
    let geometry = Rc::new(RefCell::new(Geometry {
        pending: 2 + usize::from(prep.previous.is_some()) + usize::from(prep.next.is_some()),
        ..Geometry::default()
    }));
    let read = |key: String, slot: Slot, tx: &mut Tx| {
        let geometry = geometry.clone();
        let prep = prep.clone();
        tx.read_layout(key, move |state: &mut S, rect, tx| {
            let done = {
                let mut geometry = geometry.borrow_mut();
                match slot {
                    Slot::Caret => geometry.caret = rect,
                    Slot::Leaf => geometry.leaf = rect,
                    Slot::Previous => geometry.previous = rect,
                    Slot::Next => geometry.next = rect,
                }
                geometry.pending -= 1;
                geometry.pending == 0
            };
            if done {
                resolve_geometry(state, &prep, &geometry.borrow(), tx);
            }
        });
    };
    read(crate::view::EDITOR_CARET.to_owned(), Slot::Caret, tx);
    read(prep.leaf.key.clone(), Slot::Leaf, tx);
    if let Some(previous) = &prep.previous {
        read(previous.key.clone(), Slot::Previous, tx);
    }
    if let Some(next) = &prep.next {
        read(next.key.clone(), Slot::Next, tx);
    }
}

/// Turns the rects into the one target probe and queues it, reveals an
/// unmounted virtualized neighbour, or falls back to fenced logical rows.
fn resolve_geometry<S: WindowHost>(
    state: &mut S,
    prep: &VisualPrep,
    geometry: &Geometry,
    tx: &mut Tx,
) {
    let key = S::event_key(tx).to_owned();
    let still_valid = state
        .route(&key, |window| {
            let ok = fence_matches(window, &key, prep);
            if !ok {
                window
                    .window
                    .visual_motion_queue
                    .abort_if_matching(prep.flight_gen);
            }
            ok
        })
        .unwrap_or(false);
    if !still_valid {
        return;
    }
    let (Some(caret), Some(leaf)) = (geometry.caret, geometry.leaf) else {
        fenced_legacy_visual(state, prep, prep.leaf.vrow_key.as_deref(), tx);
        return;
    };
    let line_px = prep.leaf.line_px.max(caret[3]);
    if line_px <= 0.0 || leaf[3] <= 0.0 {
        fenced_legacy_visual(state, prep, prep.leaf.vrow_key.as_deref(), tx);
        return;
    }
    let rows = ((leaf[3] / line_px).round() as usize)
        .max(prep.leaf.hard_lines)
        .max(1);
    let caret_mid = prep.upstream_row_y.unwrap_or(caret[1] + caret[3] * 0.5);
    // If `EDITOR_CARET` is still positioned in a different leaf from an earlier
    // frame (e.g. direct programmatic selection jump before the next layout),
    // avoid probing with cross-leaf coordinates and fall back to fenced logical motion.
    if caret_mid < leaf[1] - 2.0 || caret_mid > leaf[1] + leaf[3] + 2.0 {
        fenced_legacy_visual(state, prep, prep.leaf.vrow_key.as_deref(), tx);
        return;
    }
    let caret_top = caret_mid - caret[3] * 0.5;
    let caret_bottom = caret_mid + caret[3] * 0.5;
    let goal_x = prep.goal.unwrap_or_else(|| {
        if prep.upstream_row_y.is_some() {
            leaf[0] + leaf[2]
        } else {
            caret[0] + 1.0
        }
    });
    let adaptive = Some(AdaptiveProbe {
        leaf_rect: leaf,
        step_px: (line_px * 0.55).max(8.0),
        attempts: 0,
    });
    let leaf_min_y = leaf[1] + 1.0;
    let leaf_max_y = (leaf[1] + leaf[3] - 1.0).max(leaf_min_y);
    let probe = if prep.up {
        if rows == 1 || caret_top - leaf[1] <= line_px * 0.45 {
            cross_probe(prep.previous.clone(), geometry.previous, goal_x, true)
        } else {
            Probe::At {
                leaf: prep.leaf.clone(),
                x: goal_x,
                y: (caret_top - line_px * 0.5).clamp(leaf_min_y, leaf_max_y),
                adaptive,
            }
        }
    } else if rows == 1 || (leaf[1] + leaf[3]) - caret_bottom <= line_px * 0.45 {
        cross_probe(prep.next.clone(), geometry.next, goal_x, false)
    } else {
        Probe::At {
            leaf: prep.leaf.clone(),
            x: goal_x,
            y: (caret_bottom + line_px * 0.5).clamp(leaf_min_y, leaf_max_y),
            adaptive,
        }
    };
    dispatch_probe(state, prep, probe, goal_x, tx);
}

fn horizontal_dist(x: f32, start: f32, width: f32) -> f32 {
    if x < start {
        start - x
    } else if x > start + width {
        x - (start + width)
    } else {
        0.0
    }
}

/// Projects the next candidate [`VisualLeaf`] beyond `after_block` along `prep.up`
/// when multi-hop seeking skips a non-text/media-only block in Live Preview.
fn next_seek_neighbour<S: WindowHost>(
    state: &S,
    prep: &VisualPrep,
    after_block: usize,
) -> Option<VisualLeaf> {
    let view = state.view(Some(&prep.fence.window_key))?;
    let (document, pane) = view.document_and_pane(prep.fence.document)?;
    let policy = prep.fence.projection;
    let text = document.text();
    let text_end = text.end();
    let trailing_empty_line = text_end.get() == 0
        || text
            .slice(BufferOffset::new(text_end.get() - 1)..text_end)
            .as_ref()
            == "\n";
    let reveal = crate::document::effective_reveal_ranges(pane, policy, None);
    let vp = ViewportProjection::new(text, document.syntax(), policy, &reveal, None);
    let block_count = document.syntax().top_level_count();
    let applied = view.window.settings_panel.applied_settings();
    let math_enabled = applied
        .plugins
        .enabled(pica_workbench::plugins::ids::MATH_PREVIEW);
    let theme = crate::settings_host::applied_theme(&view, view.window.last_system_dark.get());
    let sheet = crate::settings_host::applied_stylesheet(&view, view.window.last_system_dark.get());
    let scale = view.window.display_scale.max(1.0);

    if prep.up {
        let mut idx = after_block;
        while idx > 0 {
            idx -= 1;
            if let Some(block) = crate::document::block_snapshot_projected(document, &vp, idx)
                && let Some(last_leaf) = block.leaves.last()
            {
                return Some(build_visual_leaf(
                    state,
                    document,
                    prep.fence.document,
                    block.index,
                    block_count,
                    last_leaf,
                    policy,
                    &reveal,
                    math_enabled,
                    theme,
                    &sheet,
                    scale,
                ));
            }
        }
        None
    } else {
        let mut idx = after_block + 1;
        while idx < block_count {
            if let Some(block) = crate::document::block_snapshot_projected(document, &vp, idx)
                && let Some(first_leaf) = block.leaves.first()
            {
                return Some(build_visual_leaf(
                    state,
                    document,
                    prep.fence.document,
                    block.index,
                    block_count,
                    first_leaf,
                    policy,
                    &reveal,
                    math_enabled,
                    theme,
                    &sheet,
                    scale,
                ));
            }
            idx += 1;
        }
        trailing_empty_line.then(|| {
            build_trailing_visual_leaf(
                prep.fence.document,
                block_count,
                text_end,
                policy,
                theme,
                &sheet,
            )
        })
    }
}

/// When `neighbour` is a rendered 2D GFM table in `LiveWysiwyg`, measures the
/// target row's horizontal cell band (`rich-table-r{rev}-{start}-r{row}-c{col}`)
/// and lands directly in the column closest to `goal_x` (scrolling the table
/// row into view first if virtualized and off-screen).
fn try_probe_live_table_band<S: WindowHost>(
    state: &S,
    prep: &VisualPrep,
    neighbour: &VisualLeaf,
    goal_x: f32,
    tx: &mut Tx,
) -> bool {
    if prep.fence.projection != ProjectionPolicy::LiveWysiwyg {
        return false;
    }
    let Some(block_idx) = neighbour.block_index else {
        return false;
    };
    let Some(view) = state.view(Some(&prep.fence.window_key)) else {
        return false;
    };
    let Some((document, _)) = view.document_and_pane(prep.fence.document) else {
        return false;
    };
    if document.syntax().top_level_kind(block_idx) != Some(pica_markdown::SyntaxKind::Table) {
        return false;
    }
    let Some(block_range) = document.syntax().top_level_range(block_idx) else {
        return false;
    };
    let Some(table) = pica_editor::TableView::at(document.syntax(), block_range.start) else {
        return false;
    };
    let target_row = if prep.up { table.body_row_count() } else { 0 };
    let cols = table.display_column_count();
    if cols == 0 {
        return false;
    }
    let table_key = format!(
        "rich-table-r{}-{}",
        document.revision().get(),
        table.range().start.get()
    );
    let cell_keys: Vec<(usize, String)> = (0..cols)
        .map(|col| (col, format!("{table_key}-r{target_row}-c{col}")))
        .collect();

    struct TableBandBatch {
        pending: usize,
        best: Option<(f32, usize)>,
    }
    let batch = Rc::new(RefCell::new(TableBandBatch {
        pending: cell_keys.len(),
        best: None,
    }));
    let prep_outer = prep.clone();
    let neighbour_outer = neighbour.clone();
    for (col_idx, cell_key) in cell_keys {
        let batch_ref = Rc::clone(&batch);
        let prep_cb = prep_outer.clone();
        let neighbour_cb = neighbour_outer.clone();
        tx.read_layout(cell_key, move |state: &mut S, rect, tx| {
            let done = {
                let mut b = batch_ref.borrow_mut();
                if let Some(r) = rect
                    && r[2] > 0.0
                    && r[3] > 0.0
                {
                    let dx = horizontal_dist(goal_x, r[0], r[2]);
                    if b.best.is_none_or(|(best_dx, _)| dx < best_dx) {
                        b.best = Some((dx, col_idx));
                    }
                }
                b.pending -= 1;
                b.pending == 0
            };
            if !done {
                return;
            }
            let best_col = batch_ref.borrow_mut().best.take().map(|(_, c)| c);
            let Some(best_col) = best_col else {
                // Table is off-screen in a virtual row: scroll it into view and retry within hop budget.
                if prep_cb.seek_hops < MAX_SEEK_HOPS
                    && let Some(vrow_key) = neighbour_cb.vrow_key.clone()
                    && prep_cb.seek_scrolled_vrow.as_deref() != Some(vrow_key.as_str())
                {
                    let mut next_prep = prep_cb.clone();
                    next_prep.seek_hops += 1;
                    next_prep.seek_scrolled_vrow = Some(vrow_key.clone());
                    next_prep.goal = Some(goal_x);
                    tx.scroll_into_view_in("document-scroll", vrow_key.clone());
                    tx.read_layout(vrow_key, move |state: &mut S, _, tx| {
                        let key = S::event_key(tx).to_owned();
                        let still_valid = state
                            .route(&key, |window| {
                                let ok = fence_matches(window, &key, &next_prep);
                                if !ok {
                                    window
                                        .window
                                        .visual_motion_queue
                                        .abort_if_matching(next_prep.flight_gen);
                                }
                                ok
                            })
                            .unwrap_or(false);
                        if !still_valid {
                            return;
                        }
                        if !try_probe_live_table_band(state, &next_prep, &neighbour_cb, goal_x, tx)
                        {
                            fenced_legacy_visual(
                                state,
                                &next_prep,
                                neighbour_cb.vrow_key.as_deref(),
                                tx,
                            );
                        }
                    });
                } else {
                    fenced_legacy_visual(state, &prep_cb, neighbour_cb.vrow_key.as_deref(), tx);
                }
                return;
            };
            let cell_offset = state.view(Some(&prep_cb.fence.window_key)).and_then(|v| {
                let (doc, _) = v.document_and_pane(prep_cb.fence.document)?;
                let range = doc.syntax().top_level_range(block_idx)?;
                let tbl = pica_editor::TableView::at(doc.syntax(), range.start)?;
                tbl.cell_range(target_row, best_col)
                    .or_else(|| {
                        (0..=best_col)
                            .rev()
                            .find_map(|c| tbl.cell_range(target_row, c))
                    })
                    .map(|r| r.start)
            });
            if let Some(off) = cell_offset {
                land(
                    state,
                    &prep_cb,
                    VisualTarget::Buffer(off, neighbour_cb.vrow_key.clone()),
                    goal_x,
                    tx,
                );
            } else {
                fenced_legacy_visual(state, &prep_cb, neighbour_cb.vrow_key.as_deref(), tx);
            }
        });
    }
    true
}

/// Advances the bounded multi-hop seek state machine past a non-text or
/// uneditable block `block_idx` along `prep.up` while preserving `goal_x`.
fn advance_seek_past_block<S: WindowHost>(
    state: &mut S,
    prep: &VisualPrep,
    block_idx: usize,
    goal_x: f32,
    tx: &mut Tx,
) {
    if let Some(next_candidate) = next_seek_neighbour(state, prep, block_idx) {
        let mut next_prep = prep.clone();
        next_prep.seek_hops += 1;
        next_prep.seek_scrolled_vrow = None;
        next_prep.goal = Some(goal_x);
        let leaf_key = next_candidate.key.clone();
        tx.read_layout(leaf_key, move |state: &mut S, rect, tx| {
            let key = S::event_key(tx).to_owned();
            let still_valid = state
                .route(&key, |window| {
                    let ok = fence_matches(window, &key, &next_prep);
                    if !ok {
                        window
                            .window
                            .visual_motion_queue
                            .abort_if_matching(next_prep.flight_gen);
                    }
                    ok
                })
                .unwrap_or(false);
            if !still_valid {
                return;
            }
            let next_probe = cross_probe(Some(next_candidate), rect, goal_x, next_prep.up);
            dispatch_probe(state, &next_prep, next_probe, goal_x, tx);
        });
    } else {
        land(state, prep, VisualTarget::Edge, goal_x, tx);
    }
}

/// Dispatches a resolved [`Probe`]: queues `text_offset_at`, measures 2D table
/// horizontal bands, runs the bounded multi-hop virtual seek state machine
/// (`MAX_SEEK_HOPS = 8`, skipping uneditable media/rule blocks while preserving
/// `goal_x`), or lands directly.
fn dispatch_probe<S: WindowHost>(
    state: &mut S,
    prep: &VisualPrep,
    probe: Probe,
    goal_x: f32,
    tx: &mut Tx,
) {
    match probe {
        Probe::At {
            leaf: target,
            x,
            y,
            adaptive,
        } => {
            let prep = prep.clone();
            tx.text_offset_at(target.key.clone(), x, y, move |state: &mut S, byte, tx| {
                if let Some(byte) = byte {
                    if let Some(ad) = adaptive {
                        let stalled_in_leaf =
                            state.view(Some(&prep.fence.window_key)).is_some_and(|v| {
                                let Some((doc, _)) = v.document_and_pane(prep.fence.document)
                                else {
                                    return false;
                                };
                                let probed = target.rendered_to_buffer(doc.text(), byte);
                                (prep.up && probed >= prep.head)
                                    || (!prep.up && probed <= prep.head)
                            });
                        if stalled_in_leaf {
                            let next_y = if prep.up {
                                y - ad.step_px
                            } else {
                                y + ad.step_px
                            };
                            let in_leaf = next_y >= ad.leaf_rect[1] + 0.5
                                && next_y <= ad.leaf_rect[1] + ad.leaf_rect[3] - 0.5;
                            if in_leaf && ad.attempts < 5 {
                                dispatch_probe(
                                    state,
                                    &prep,
                                    Probe::At {
                                        leaf: target,
                                        x,
                                        y: next_y,
                                        adaptive: Some(AdaptiveProbe {
                                            attempts: ad.attempts + 1,
                                            ..ad
                                        }),
                                    },
                                    goal_x,
                                    tx,
                                );
                                return;
                            }
                            // Stepped past the leaf's vertical bounds: cross cleanly to neighbour.
                            let neighbour = if prep.up {
                                prep.previous.clone()
                            } else {
                                prep.next.clone()
                            };
                            if let Some(nb) = neighbour {
                                let prep_nb = prep.clone();
                                let nb_key = nb.key.clone();
                                tx.read_layout(nb_key, move |state: &mut S, rect, tx| {
                                    let key = S::event_key(tx).to_owned();
                                    let still_valid = state
                                        .route(&key, |window| {
                                            let ok = fence_matches(window, &key, &prep_nb);
                                            if !ok {
                                                window
                                                    .window
                                                    .visual_motion_queue
                                                    .abort_if_matching(prep_nb.flight_gen);
                                            }
                                            ok
                                        })
                                        .unwrap_or(false);
                                    if !still_valid {
                                        return;
                                    }
                                    let next_probe =
                                        cross_probe(Some(nb), rect, goal_x, prep_nb.up);
                                    dispatch_probe(state, &prep_nb, next_probe, goal_x, tx);
                                });
                            } else {
                                land(state, &prep, VisualTarget::Edge, goal_x, tx);
                            }
                            return;
                        }
                    }
                    land(state, &prep, VisualTarget::Byte(target, byte), goal_x, tx);
                    return;
                }
                // `text_offset_at` returns `None` when a mounted leaf key belongs to
                // a non-text decorative/rich element (e.g. Live `ThematicBreak` hairline,
                // standalone media/diagram/math card): skip past it within `MAX_SEEK_HOPS`.
                let key = S::event_key(tx).to_owned();
                let still_valid = state
                    .route(&key, |window| {
                        let ok = fence_matches(window, &key, &prep);
                        if !ok {
                            window
                                .window
                                .visual_motion_queue
                                .abort_if_matching(prep.flight_gen);
                        }
                        ok
                    })
                    .unwrap_or(false);
                if !still_valid {
                    return;
                }
                if prep.seek_hops < MAX_SEEK_HOPS
                    && let Some(block_idx) = target.block_index
                    && target.block_index != prep.leaf.block_index
                {
                    advance_seek_past_block(state, &prep, block_idx, goal_x, tx);
                    return;
                }
                fenced_legacy_visual(state, &prep, target.vrow_key.as_deref(), tx);
            });
        }
        Probe::UnmountedNeighbour(neighbour) => {
            if try_probe_live_table_band(state, prep, &neighbour, goal_x, tx) {
                return;
            }
            if prep.seek_hops < MAX_SEEK_HOPS {
                // 1. If this candidate sits in a virtual row we haven't scrolled into view yet,
                //    scroll the row into view first and re-measure its leaf on the next hop.
                if let Some(vrow_key) = neighbour.vrow_key.clone()
                    && prep.seek_scrolled_vrow.as_deref() != Some(vrow_key.as_str())
                {
                    let mut next_prep = prep.clone();
                    next_prep.seek_hops += 1;
                    next_prep.seek_scrolled_vrow = Some(vrow_key.clone());
                    next_prep.goal = Some(goal_x);
                    tx.scroll_into_view_in("document-scroll", vrow_key);
                    let leaf_key = neighbour.key.clone();
                    tx.read_layout(leaf_key, move |state: &mut S, rect, tx| {
                        let key = S::event_key(tx).to_owned();
                        let still_valid = state
                            .route(&key, |window| {
                                let ok = fence_matches(window, &key, &next_prep);
                                if !ok {
                                    window
                                        .window
                                        .visual_motion_queue
                                        .abort_if_matching(next_prep.flight_gen);
                                }
                                ok
                            })
                            .unwrap_or(false);
                        if !still_valid {
                            return;
                        }
                        let next_probe = cross_probe(Some(neighbour), rect, goal_x, next_prep.up);
                        dispatch_probe(state, &next_prep, next_probe, goal_x, tx);
                    });
                    return;
                }
                // 2. Otherwise the candidate block is a mounted non-text island (e.g. thematic
                //    break, standalone image card, diagram/math card): skip cleanly past it along
                //    the travel direction while preserving `goal_x` within `MAX_SEEK_HOPS`.
                if let Some(block_idx) = neighbour.block_index {
                    advance_seek_past_block(state, prep, block_idx, goal_x, tx);
                    return;
                }
            }
            fenced_legacy_visual(state, prep, neighbour.vrow_key.as_deref(), tx);
        }
        Probe::Resolved(target) => land(state, prep, target, goal_x, tx),
    }
}

/// The probe one step across the leaf boundary: the previous leaf's last row
/// or the next leaf's first row at the goal column. An empty neighbour takes
/// its only byte; an unmounted neighbour triggers reveal/recovery rather than
/// getting stuck; no neighbour at all means the document edge.
fn cross_probe(
    neighbour: Option<VisualLeaf>,
    rect: Option<[f32; 4]>,
    goal_x: f32,
    up: bool,
) -> Probe {
    let Some(neighbour) = neighbour else {
        return Probe::Resolved(VisualTarget::Edge);
    };
    if neighbour.non_text_island {
        return Probe::UnmountedNeighbour(neighbour);
    }
    let Some(rect) = rect else {
        return Probe::UnmountedNeighbour(neighbour);
    };
    if neighbour.rendered_len == 0 {
        return Probe::Resolved(VisualTarget::Byte(neighbour, 0));
    }
    Probe::At {
        leaf: neighbour,
        x: goal_x,
        y: if up {
            rect[1] + rect[3] - 1.0
        } else {
            rect[1] + 1.0
        },
        adaptive: None,
    }
}

/// Conservative check for whether the logical row holding `head` could
/// soft-wrap inside the active viewport. Short unwrapped lines return `false`
/// so `Home`/`End` resolves synchronously in 0 frames.
fn logical_row_may_soft_wrap<S: WindowHost>(state: &S, window_key: &str) -> bool {
    let Some(view) = state.view(Some(window_key)) else {
        return false;
    };
    let Some(id) = view.active_document() else {
        return false;
    };
    let Some((doc, pane)) = view.document_and_pane(id) else {
        return false;
    };
    if pane.marked_range().is_some() || pane.selections().selections().len() != 1 {
        return false;
    }
    let head = pane.selections().primary().head;
    let text = doc.text();
    let Some(row) = text.line_range(text.offset_to_point(head).row) else {
        return false;
    };
    let line = text.slice(row);
    // Quick conservative lower-bound width vs reading column width: if even at
    // generous per-char width the line is well under the viewport, it cannot wrap.
    let char_count = line.chars().count();
    if char_count <= 16 {
        return false;
    }
    let avail_w = view
        .window
        .editor_scroll_rect
        .map_or(720.0, |r| (r[2] - 48.0).max(200.0));
    let font_sz = view
        .window
        .settings_panel
        .applied_settings()
        .typography
        .font_size
        .max(12.0);
    // CJK chars can be ~1.05 * font_sz wide; ASCII average ~0.6 * font_sz.
    let upper_bound_px: f32 = line
        .chars()
        .map(|c| {
            if c.is_ascii() {
                font_sz * 0.72
            } else {
                font_sz * 1.15
            }
        })
        .sum();
    upper_bound_px >= avail_w * 0.78
}

/// Moves the caret to the start (`!to_end`) or end (`to_end`) of the current
/// visual wrapped line, tracking [`crate::state::CaretAffinity::Upstream`] when
/// `LineEnd` lands on a soft-wrap boundary. Short unwrapped lines resolve
/// synchronously in 0 frames.
pub(crate) fn visual_line_edge_motion<S: WindowHost>(
    state: &mut S,
    to_end: bool,
    extend: bool,
    tx: &mut Tx,
) -> bool {
    let key = S::event_key(tx).to_owned();
    let fallback_motion = if to_end {
        Motion::LineEnd
    } else {
        Motion::LineStart
    };
    if !logical_row_may_soft_wrap(state, &key) {
        return state
            .route(&key, |window| {
                window.window.visual_motion_queue.cancel();
                let handled = window.apply_key_motion(fallback_motion, extend);
                if handled {
                    crate::input::reveal_caret(tx);
                }
                handled
            })
            .unwrap_or(false);
    }
    let outcome = state
        .view(Some(&key))
        .map_or(VisualOutcome::NoDocument, |view| {
            prepare_visual(state, &view, &key, !to_end, extend)
        });
    let VisualOutcome::Prepared(prep) = outcome else {
        return match outcome {
            VisualOutcome::NoDocument => false,
            VisualOutcome::Legacy | VisualOutcome::Prepared(_) => state
                .route(&key, |window| {
                    window.window.visual_motion_queue.cancel();
                    let handled = window.apply_key_motion(fallback_motion, extend);
                    if handled {
                        crate::input::reveal_caret(tx);
                    }
                    handled
                })
                .unwrap_or(false),
        };
    };
    state.route(&key, |window| {
        window.window.visual_motion_queue.cancel();
    });
    struct EdgeGeom {
        caret: Option<[f32; 4]>,
        leaf: Option<[f32; 4]>,
        pending: usize,
    }
    let geom = Rc::new(RefCell::new(EdgeGeom {
        caret: None,
        leaf: None,
        pending: 2,
    }));
    let read_one = |elem_key: String, is_caret: bool, tx: &mut Tx| {
        let geom = Rc::clone(&geom);
        let prep = (*prep).clone();
        tx.read_layout(elem_key, move |state: &mut S, rect, tx| {
            let done = {
                let mut g = geom.borrow_mut();
                if is_caret {
                    g.caret = rect;
                } else {
                    g.leaf = rect;
                }
                g.pending -= 1;
                g.pending == 0
            };
            if !done {
                return;
            }
            let (caret_opt, leaf_opt) = {
                let g = geom.borrow();
                (g.caret, g.leaf)
            };
            let wkey = S::event_key(tx).to_owned();
            let valid = state
                .route(&wkey, |w| fence_matches(w, &wkey, &prep))
                .unwrap_or(false);
            if !valid {
                return;
            }
            let (Some(caret), Some(leaf)) = (caret_opt, leaf_opt) else {
                state.route(&wkey, |w| {
                    if w.apply_key_motion(fallback_motion, extend) {
                        crate::input::reveal_caret(tx);
                    }
                });
                return;
            };
            let row_mid_y = prep.upstream_row_y.unwrap_or(caret[1] + caret[3] * 0.5);
            let probe_x = if to_end {
                leaf[0] + leaf[2] + 4.0
            } else {
                leaf[0]
            };
            let leaf_w = leaf[2];
            let target_leaf = prep.leaf.clone();
            let prep_cb = prep.clone();
            tx.text_offset_at(
                target_leaf.key.clone(),
                probe_x,
                row_mid_y,
                move |state: &mut S, byte, tx| {
                    let wkey = S::event_key(tx).to_owned();
                    state.route(&wkey, |window| {
                        if !fence_matches(window, &wkey, &prep_cb) {
                            return;
                        }
                        let Some(byte) = byte else {
                            if window.apply_key_motion(fallback_motion, extend) {
                                crate::input::reveal_caret(tx);
                            }
                            return;
                        };
                        let Some((doc, pane)) = window.document_and_pane(prep_cb.fence.document)
                        else {
                            return;
                        };
                        let text = doc.text();
                        let mut resolved = target_leaf.rendered_to_buffer(text, byte);
                        let map = projection(doc, pane);
                        if !to_end
                            && let Some((_, marker_end)) =
                                leading_block_marker_bounds(text, &map, resolved)
                            && resolved < marker_end
                        {
                            resolved = marker_end;
                        }
                        let row = text.line_range(text.offset_to_point(prep_cb.head).row);
                        let is_soft_wrap_end = to_end
                            && !extend
                            && byte > 0
                            && byte < target_leaf.rendered_len
                            && row.is_some_and(|r| resolved < r.end);
                        let selections = pane.selections().clone();
                        let index = selections.primary_index();
                        let mut moved: Vec<Selection> = selections.iter().copied().collect();
                        moved[index] = if extend {
                            Selection::new(prep_cb.anchor, resolved)
                        } else {
                            Selection::caret(resolved)
                        };
                        let primary = moved[index];
                        let others = moved
                            .into_iter()
                            .enumerate()
                            .filter_map(|(i, sel)| (i != index).then_some(sel));
                        if window.replace_selections_in_pane(
                            prep_cb.fence.document,
                            prep_cb.fence.pane,
                            SelectionSet::new(primary, others),
                        ) {
                            window.clear_vertical_goal();
                            if is_soft_wrap_end {
                                window.window.caret_affinity =
                                    Some(crate::state::CaretAffinityState {
                                        affinity: crate::state::CaretAffinity::Upstream,
                                        document: prep_cb.fence.document,
                                        pane: prep_cb.fence.pane,
                                        revision: prep_cb.fence.revision,
                                        head: resolved,
                                        upstream_row_y: row_mid_y,
                                        upstream_right_dx: (leaf_w - 2.0).max(0.0),
                                    });
                            } else {
                                window.window.caret_affinity = None;
                            }
                            crate::input::reveal_caret(tx);
                        }
                    });
                },
            );
        });
    };
    read_one(crate::view::EDITOR_CARET.to_owned(), true, tx);
    read_one(prep.leaf.key.clone(), false, tx);
    true
}

/// Installs the probed landing after verifying the full [`VisualFence`]: maps
/// the rendered byte through the leaf's omission-aware segment table, breaks the
/// undo coalescing step, updates the scoped [`VisualGoal`], and reveals the caret.
fn land<S: WindowHost>(
    state: &mut S,
    prep: &VisualPrep,
    target: VisualTarget,
    goal_x: f32,
    tx: &mut Tx,
) {
    let key = S::event_key(tx).to_owned();
    let mut landed = false;
    let mut reveal_vrow: Option<String> = None;
    let mut next_step: Option<QueuedVisualStep> = None;
    state.route(&key, |window| {
        if !fence_matches(window, &key, prep) {
            window
                .window
                .visual_motion_queue
                .abort_if_matching(prep.flight_gen);
            return;
        }
        if !prep.up
            && !prep.extend
            && matches!(target, VisualTarget::Edge)
            && window.leave_trailing_block(pica_editor::commands::TrailingEscape::VisualBottomEdge)
        {
            landed = true;
            window
                .window
                .visual_motion_queue
                .abort_if_matching(prep.flight_gen);
            return;
        }
        let (head, hit_boundary_dir) = {
            let Some((document, pane)) = window.document_and_pane(prep.fence.document) else {
                window
                    .window
                    .visual_motion_queue
                    .abort_if_matching(prep.flight_gen);
                return;
            };
            let text = document.text();
            let text_end = text.end();
            let mut resolved = match &target {
                VisualTarget::Byte(leaf, byte) => {
                    reveal_vrow.clone_from(&leaf.vrow_key);
                    leaf.rendered_to_buffer(text, *byte)
                }
                VisualTarget::Buffer(off, vrow) => {
                    reveal_vrow.clone_from(vrow);
                    snap_to_grapheme(text, *off)
                }
                VisualTarget::Edge => {
                    let block_count = document.syntax().top_level_count();
                    let target_block = if prep.up {
                        0
                    } else {
                        block_count.saturating_sub(1)
                    };
                    reveal_vrow = crate::view::virtual_row_key(
                        prep.fence.document,
                        target_block,
                        block_count,
                    );
                    if prep.up {
                        BufferOffset::ZERO
                    } else {
                        text_end
                    }
                }
            };
            // Monotonicity guard: a probed byte must never stall or move
            // backwards when not already at the document boundary.
            let stalled = matches!(&target, VisualTarget::Byte(_, _))
                && ((prep.up && resolved >= prep.head && prep.head > BufferOffset::ZERO)
                    || (!prep.up && resolved <= prep.head && prep.head < text_end));
            if stalled {
                let fallback_goal = VerticalGoal::at(text, prep.head);
                if let Some(fallback) = vertical_target(text, prep.head, prep.up, fallback_goal) {
                    resolved = snap_to_grapheme(text, fallback);
                }
            }
            let map = projection(document, pane);
            if let Some((_, marker_end)) = leading_block_marker_bounds(text, &map, resolved)
                && resolved < marker_end
            {
                resolved = marker_end;
            }
            let at_edge = (prep.up && resolved == BufferOffset::ZERO)
                || (!prep.up && resolved == text_end)
                || (resolved == prep.head);
            (resolved, at_edge.then_some(prep.up))
        };
        let Some(selections) = window
            .document_and_pane(prep.fence.document)
            .map(|(_, pane)| pane.selections().clone())
        else {
            window
                .window
                .visual_motion_queue
                .abort_if_matching(prep.flight_gen);
            return;
        };
        let index = selections.primary_index();
        let mut moved: Vec<Selection> = selections.iter().copied().collect();
        moved[index] = if prep.extend {
            Selection::new(prep.anchor, head)
        } else {
            Selection::caret(head)
        };
        let primary = moved[index];
        let others = moved
            .into_iter()
            .enumerate()
            .filter_map(|(other, selection)| (other != index).then_some(selection));
        if window.replace_selections_in_pane(
            prep.fence.document,
            prep.fence.pane,
            SelectionSet::new(primary, others),
        ) {
            landed = true;
        }
        // The column outlives the move within this exact context so the next
        // step probes the same x.
        window.window.visual_goal = Some(VisualGoal {
            x: goal_x,
            document: prep.fence.document,
            pane: prep.fence.pane,
            dock_slot: prep.fence.dock_slot,
            projection: prep.fence.projection,
            revision: prep.fence.revision,
            head,
            layout_fingerprint: prep.fence.layout_fingerprint,
        });
        next_step = window
            .window
            .visual_motion_queue
            .finish_and_pop(prep.flight_gen, hit_boundary_dir);
    });
    if landed {
        if let Some(vrow) = reveal_vrow {
            tx.scroll_into_view_in("document-scroll", vrow);
        }
        tx.scroll_into_view(crate::view::EDITOR_CARET);
    }
    if let Some(step) = next_step {
        let _ = start_visual_step(state, &key, step.up, step.extend, tx);
    }
}

/// Serves a synchronous fallback (e.g. multi-selection) through logical rows and
/// reveals the caret (mounting its virtual row first when virtualized).
fn legacy_visual<S: WindowHost>(state: &mut S, up: bool, extend: bool, tx: &mut Tx) {
    let key = S::event_key(tx).to_owned();
    let mut target_vrow: Option<String> = None;
    state.route(&key, |window| {
        window.apply_key_motion(if up { Motion::Up } else { Motion::Down }, extend);
        target_vrow = active_caret_vrow_key(window);
    });
    if let Some(vrow) = target_vrow {
        tx.scroll_into_view_in("document-scroll", vrow);
    }
    tx.scroll_into_view(crate::view::EDITOR_CARET);
}

/// Serves an asynchronous fallback only when the full [`VisualFence`] still
/// matches the originating request, then mounts the target virtual row if needed.
fn fenced_legacy_visual<S: WindowHost>(
    state: &mut S,
    prep: &VisualPrep,
    hint_vrow_key: Option<&str>,
    tx: &mut Tx,
) {
    let key = S::event_key(tx).to_owned();
    let mut reveal_vrow: Option<Option<String>> = None;
    let mut next_step: Option<QueuedVisualStep> = None;
    state.route(&key, |window| {
        if !fence_matches(window, &key, prep) {
            window
                .window
                .visual_motion_queue
                .abort_if_matching(prep.flight_gen);
            return;
        }
        let moved =
            window.apply_key_motion(if prep.up { Motion::Up } else { Motion::Down }, prep.extend);
        reveal_vrow =
            Some(active_caret_vrow_key(window).or_else(|| hint_vrow_key.map(str::to_owned)));
        next_step = window
            .window
            .visual_motion_queue
            .finish_and_pop(prep.flight_gen, (!moved).then_some(prep.up));
    });
    if let Some(vrow_opt) = reveal_vrow {
        if let Some(vrow) = vrow_opt {
            tx.scroll_into_view_in("document-scroll", vrow);
        }
        tx.scroll_into_view(crate::view::EDITOR_CARET);
    }
    if let Some(step) = next_step {
        let _ = start_visual_step(state, &key, step.up, step.extend, tx);
    }
}

/// Returns the focused-pane virtual row key holding the active caret, when the
/// active document is virtualized.
fn active_caret_vrow_key(window: &WindowViewMut<'_>) -> Option<String> {
    let id = window.active_document()?;
    let (doc, pane) = window.document_and_pane(id)?;
    let block_count = doc.syntax().top_level_count();
    let head = pane.selections().primary().head;
    let trailing = crate::document::has_trailing_empty_line(doc.text(), pane.projection());
    let block_idx = if trailing && head == doc.text().end() {
        block_count
    } else {
        doc.syntax()
            .top_level_index_at(head)
            .unwrap_or_else(|| block_count.saturating_sub(1))
    };
    crate::view::virtual_row_key(id, block_idx, block_count)
}

impl WindowViewMut<'_> {
    /// Moves every caret of the active pane by `motion` and remembers per-caret
    /// vertical goals between consecutive `Up`/`Down`/`PageUp`/`PageDown` presses.
    ///
    /// This is the key-binding entry point. Vertical motions reuse the window's
    /// stored per-caret [`VerticalGoal`]s while they still belong to the same
    /// document, pane, and selection heads (so short rows in between do not
    /// shrink any caret's column and secondary carets keep independent columns),
    /// and capture fresh per-caret goals otherwise. Every non-vertical motion
    /// clears both logical and visual vertical goals. Returns `false` without
    /// an active document or when nothing moved.
    pub fn apply_key_motion(&mut self, motion: Motion, extend: bool) -> bool {
        let vertical = matches!(
            motion,
            Motion::Up | Motion::Down | Motion::PageUp(_) | Motion::PageDown(_)
        );
        if !vertical {
            let moved = self.apply_motion_with_goal(motion, extend, None);
            self.window.vertical_goal = None;
            self.window.visual_goal = None;
            self.window.visual_motion_queue.cancel();
            return moved;
        }
        let Some(id) = self.active_document() else {
            self.window.vertical_goal = None;
            return false;
        };
        let Some(pane_id) = self.window.active_pane_id(id) else {
            self.window.vertical_goal = None;
            return false;
        };
        let dock_slot = self.window.sub.dock.active_pane;
        let goals = {
            let Some((document, pane)) = self.document_and_pane(id) else {
                self.window.vertical_goal = None;
                return false;
            };
            let current_selections = pane.selections().selections();
            let stored = self.window.vertical_goal.as_ref().filter(|state| {
                state.document == id
                    && state.pane == pane_id
                    && state.dock_slot == dock_slot
                    && state.goals.len() == current_selections.len()
                    && state
                        .goals
                        .iter()
                        .zip(current_selections)
                        .all(|(goal, sel)| goal.head == sel.head)
            });
            match stored {
                Some(state) => state.goals.clone(),
                None => current_selections
                    .iter()
                    .map(|sel| VerticalGoal::at(document.text(), sel.head))
                    .collect(),
            }
        };
        let (moved, updated_goals) = self.apply_motion_with_goals(motion, extend, Some(&goals));
        self.window.vertical_goal = updated_goals.map(|next_goals| VerticalGoalState {
            document: id,
            pane: pane_id,
            dock_slot,
            goals: next_goals,
        });
        moved
    }

    /// Forgets the remembered vertical goal, so the next Up/Down starts from
    /// the caret's own column. Call after any edit or horizontal move.
    pub fn clear_vertical_goal(&mut self) {
        self.window.vertical_goal = None;
        self.window.visual_goal = None;
        self.window.visual_motion_queue.cancel();
    }

    /// Moves every caret of the active pane by `motion` with an optional
    /// host-held vertical goal for the primary caret (any secondary carets
    /// still retain their own individual columns).
    ///
    /// The goal is only consulted by vertical motions. Pass `None` to capture
    /// each caret's goal from its current column.
    pub fn apply_motion_with_goal(
        &mut self,
        motion: Motion,
        extend: bool,
        goal: Option<VerticalGoal>,
    ) -> bool {
        let per_caret = goal.and_then(|primary_goal| {
            let id = self.active_document()?;
            let (document, pane) = self.document_and_pane(id)?;
            let selections = pane.selections();
            let primary_index = selections.primary_index();
            Some(
                selections
                    .selections()
                    .iter()
                    .enumerate()
                    .map(|(index, sel)| {
                        if index == primary_index {
                            primary_goal
                        } else {
                            VerticalGoal::at(document.text(), sel.head)
                        }
                    })
                    .collect::<Vec<_>>(),
            )
        });
        let (moved, _) = self.apply_motion_with_goals(motion, extend, per_caret.as_deref());
        moved
    }

    /// Moves every caret using per-caret vertical goals and returns whether the
    /// selection set changed together with the post-normalization goal list.
    fn apply_motion_with_goals(
        &mut self,
        motion: Motion,
        extend: bool,
        goals: Option<&[VerticalGoal]>,
    ) -> (bool, Option<Vec<VerticalGoal>>) {
        self.ime_cancel();
        let Some(id) = self.active_document() else {
            return (false, None);
        };
        let Some((document, pane)) = self.document_and_pane(id) else {
            return (false, None);
        };
        let text = document.text();
        let selections = pane.selections().clone();
        let vertical = matches!(
            motion,
            Motion::Up | Motion::Down | Motion::PageUp(_) | Motion::PageDown(_)
        );
        let resolved_goals: Vec<VerticalGoal> = selections
            .selections()
            .iter()
            .enumerate()
            .map(|(index, selection)| {
                if vertical
                    && let Some(provided) = goals.and_then(|slice| slice.get(index)).copied()
                {
                    provided
                } else {
                    VerticalGoal::at(text, selection.head)
                }
            })
            .collect();
        let map = projection(document, pane);
        let primary_index = selections.primary_index();
        let moved_entries: Vec<(Selection, usize, bool)> = selections
            .iter()
            .enumerate()
            .map(|(index, selection)| {
                let goal = resolved_goals[index];
                let next_sel = moved_selection(text, &map, *selection, motion, extend, goal);
                (next_sel, goal.graphemes, index == primary_index)
            })
            .collect();
        let primary = moved_entries[primary_index].0;
        let others = moved_entries
            .iter()
            .enumerate()
            .filter_map(|(index, (selection, _, _))| {
                (index != primary_index).then_some(*selection)
            });
        let moved_set = SelectionSet::new(primary, others);
        let next_goals = if vertical {
            Some(map_normalized_goals(&moved_entries, &moved_set))
        } else {
            None
        };
        if moved_set == selections {
            return (false, next_goals);
        }
        (self.replace_selections(id, moved_set), next_goals)
    }

    /// Installs `selections` in the active pane, breaks undo coalescing when
    /// selections actually change, and reports whether anything changed.
    fn replace_selections(&mut self, id: DocumentId, selections: SelectionSet) -> bool {
        let Some(pane_id) = self.window.active_pane_id(id) else {
            return false;
        };
        self.replace_selections_in_pane(id, pane_id, selections)
    }

    /// Installs `selections` in an explicit `(id, pane_id)`, breaks undo
    /// coalescing on a real selection change, and syncs the table menu.
    fn replace_selections_in_pane(
        &mut self,
        id: DocumentId,
        pane_id: PaneId,
        selections: SelectionSet,
    ) -> bool {
        self.window.caret_affinity = None;
        let Some(document) = self.workspace.document_mut(id) else {
            return false;
        };
        if selections.check(document.text()).is_err() {
            return false;
        }
        let Some(pane) = document.pane_mut(pane_id) else {
            return false;
        };
        let changed = pane.selections() != &selections;
        pane.set_selections(selections);
        if changed {
            document.break_undo_step();
            self.sync_table_menu(id);
        }
        changed
    }
}

fn selections_merge(first: Selection, next: Selection) -> bool {
    next.start() < first.end()
        || (next.start() == first.end() && (first.is_empty() || next.is_empty()))
}

fn selection_with_ends(direction: Selection, start: BufferOffset, end: BufferOffset) -> Selection {
    if direction.is_reversed() {
        Selection::new(end, start)
    } else {
        Selection::new(start, end)
    }
}

/// Maps each surviving selection in a normalized [`SelectionSet`] back to its
/// originating grapheme goal, mirroring [`SelectionSet::new`]'s sort and merge
/// tie-breaking (primary wins on primary merge; earliest wins otherwise).
fn map_normalized_goals(
    entries: &[(Selection, usize, bool)],
    normalized: &SelectionSet,
) -> Vec<VerticalGoal> {
    let mut sorted: Vec<(Selection, usize, bool)> = entries.to_vec();
    sorted.sort_by_key(|(selection, _, is_primary)| {
        (selection.start(), selection.end(), !*is_primary)
    });
    let mut merged: Vec<(Selection, usize, bool)> = Vec::with_capacity(sorted.len());
    for (selection, graphemes, is_primary) in sorted {
        match merged.last_mut() {
            Some((last_sel, last_graphemes, last_is_primary))
                if selections_merge(*last_sel, selection) =>
            {
                let direction = if is_primary && !*last_is_primary {
                    *last_graphemes = graphemes;
                    selection
                } else {
                    *last_sel
                };
                *last_sel = selection_with_ends(
                    direction,
                    last_sel.start(),
                    last_sel.end().max(selection.end()),
                );
                *last_is_primary |= is_primary;
            }
            _ => merged.push((selection, graphemes, is_primary)),
        }
    }
    normalized
        .selections()
        .iter()
        .enumerate()
        .map(|(index, sel)| {
            let graphemes = merged.get(index).map_or(0, |(_, graphemes, _)| *graphemes);
            VerticalGoal {
                graphemes,
                head: sel.head,
            }
        })
        .collect()
}

#[cfg(test)]
#[path = "editor_motion_tests.rs"]
mod tests;
