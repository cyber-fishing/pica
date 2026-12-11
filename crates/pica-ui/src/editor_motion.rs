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
//! * [`WindowViewMut::apply_motion`], [`WindowViewMut::select_word`],
//!   [`WindowViewMut::select_block`] and [`WindowViewMut::delete_selection`]
//!   use only fields the window already exposes and report whether anything
//!   changed.
//! * The public workbench surface deletes text only through a selection, so
//!   [`WindowViewMut::delete_selection`] selects the range and runs the real
//!   `insert_text("")` command instead of opening a second transaction path.
//! * [`WindowViewMut::select_block`] is available to pointer or command
//!   sources now; binding it to keys additionally needs `input.rs` to claim
//!   the chord.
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
    buffer_start: BufferOffset,
    len: usize,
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
            let end = seg.rendered_start + seg.len;
            if local <= end {
                let delta = local.saturating_sub(seg.rendered_start).min(seg.len);
                let raw = BufferOffset::new(seg.buffer_start.get() + delta);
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
        let len = run.text.len();
        hard_newlines += run.text.as_bytes().iter().filter(|&&b| b == b'\n').count();
        segments.push(RenderedSegment {
            rendered_start: rendered_len,
            buffer_start: run.range.start,
            len,
        });
        rendered_len += len;
    }
    let non_text_island = is_live
        && matches!(leaf.kind, pica_editor::LeafKind::ThematicBreak)
        && !crate::document::leaf_touches_reveal(&leaf.range, document.text(), reveal);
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

/// The word around `at`: letters, digits, `_` and CJK text, widened one
/// grapheme at a time so combining marks stay with their base.
///
/// A position with no word grapheme beside it falls back to the single
/// grapheme under (or just before) the caret, so emoji and punctuation are
/// still selectable as one unit.
// Retained for pointer word-selection wiring; unused until pointer
// hit-testing lands (see the module doc).
#[allow(dead_code)]
#[must_use]
pub fn word_span(text: &Rope, at: BufferOffset) -> Option<Range<BufferOffset>> {
    let at = snap_to_grapheme(text, at);
    let mut start = at;
    while start > BufferOffset::ZERO {
        let previous = text.prev_grapheme_boundary(start);
        if !is_word_grapheme(text, previous, start) {
            break;
        }
        start = previous;
    }
    let mut end = at;
    while end < text.end() {
        let next = text.next_grapheme_boundary(end);
        if !is_word_grapheme(text, end, next) {
            break;
        }
        end = next;
    }
    if start < end {
        return Some(start..end);
    }
    if at < text.end() {
        return Some(at..text.next_grapheme_boundary(at));
    }
    (at > BufferOffset::ZERO).then(|| text.prev_grapheme_boundary(at)..at)
}

// Retained for pointer word-selection wiring; unused until pointer
// hit-testing lands (see the module doc).
#[allow(dead_code)]
fn is_word_grapheme(text: &Rope, start: BufferOffset, end: BufferOffset) -> bool {
    text.slice(start..end)
        .chars()
        .next()
        .is_some_and(|character| character.is_alphanumeric() || character == '_')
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

    /// Moves every caret of the active pane by `motion`; with `extend` the
    /// anchors stay fixed. Returns `false` without an active document or when
    /// nothing moved.
    ///
    /// Any IME composition is cancelled first, matching the pane's other
    /// cursor and editing commands.
    ///
    /// Each caret captures its own vertical goal from its current column; see
    /// [`Self::apply_motion_with_goal`] for a host-held primary goal.
    // Retained for pointer and command wiring; unused until a chord or pointer
    // source claims it (see the module doc).
    #[allow(dead_code)]
    pub fn apply_motion(&mut self, motion: Motion, extend: bool) -> bool {
        self.apply_motion_with_goal(motion, extend, None)
    }

    /// [`Self::apply_motion`] with a host-held vertical goal for the primary
    /// caret (any secondary carets still retain their own individual columns).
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

    /// Selects the word around each caret, or the single grapheme under it
    /// where there is no word. With `extend`, the anchors stay and the heads
    /// move to the word edge in the direction of travel.
    // Retained for pointer word-selection wiring; unused until pointer
    // hit-testing lands (see the module doc).
    #[allow(dead_code)]
    pub fn select_word(&mut self, extend: bool) -> bool {
        self.ime_cancel();
        let Some(id) = self.active_document() else {
            return false;
        };
        let Some((document, pane)) = self.document_and_pane(id) else {
            return false;
        };
        let text = document.text();
        let selections = pane.selections().clone();
        let mut moved = Vec::with_capacity(selections.selections().len());
        for selection in selections.iter() {
            let Some(span) = word_span(text, selection.head) else {
                return false;
            };
            moved.push(if extend {
                if selection.is_reversed() {
                    Selection::new(selection.anchor, span.start)
                } else {
                    Selection::new(selection.anchor, span.end)
                }
            } else {
                Selection::new(span.start, span.end)
            });
        }
        let primary = moved[selections.primary_index()];
        let others = moved
            .into_iter()
            .enumerate()
            .filter_map(|(index, selection)| {
                (index != selections.primary_index()).then_some(selection)
            });
        self.replace_selections(id, SelectionSet::new(primary, others))
    }

    /// Selects the whole top-level block holding the primary caret, using the
    /// `pica-markdown` CST's block ranges rather than blank-line scanning.
    ///
    /// With `extend`, the anchor stays and the head moves to the end of the
    /// block under the head (`forward`), or of the next block when the head
    /// already sits on a block end; backwards it moves to the block start.
    // Retained for pointer and command wiring; unused until pointer
    // hit-testing or a chord claims it (see the module doc).
    #[allow(dead_code)]
    pub fn select_block(&mut self, extend: bool, forward: bool) -> bool {
        self.ime_cancel();
        let Some(id) = self.active_document() else {
            return false;
        };
        let Some((document, pane)) = self.document_and_pane(id) else {
            return false;
        };
        let selections = pane.selections().clone();
        let primary = selections.primary();
        let selection = if extend {
            let head = if forward {
                block_edge_forward(document, primary.head)
            } else {
                block_edge_backward(document, primary.head)
            };
            Selection::new(primary.anchor, head)
        } else {
            let Some(range) = block_at(document, primary.head) else {
                return false;
            };
            Selection::new(range.start, range.end)
        };
        let mut moved: Vec<Selection> = selections.iter().copied().collect();
        moved[selections.primary_index()] = selection;
        let primary = moved[selections.primary_index()];
        let others = moved
            .into_iter()
            .enumerate()
            .filter_map(|(index, selection)| {
                (index != selections.primary_index()).then_some(selection)
            });
        self.replace_selections(id, SelectionSet::new(primary, others))
    }

    /// Deletes `range` through the real editing command: the selection is set
    /// first and `insert_text("")` removes it, with the same undo step and
    /// dirty tracking as Backspace on a selection.
    // Retained for pointer-driven range deletion; unused until pointer
    // hit-testing lands (see the module doc).
    #[allow(dead_code)]
    pub fn delete_selection(&mut self, range: Range<BufferOffset>) -> bool {
        if range.start >= range.end {
            return false;
        }
        if !self.select_buffer_range(range, false) {
            return false;
        }
        self.insert_text("")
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

/// The block holding `at`; at the document end, the last block.
// Retained for pointer block-selection wiring; unused until pointer
// hit-testing lands (see the module doc).
#[allow(dead_code)]
fn block_at(document: &DocumentSession, at: BufferOffset) -> Option<Range<BufferOffset>> {
    let syntax = document.syntax();
    let at = at.min(document.text().end());
    let index = syntax.top_level_index_at(at)?;
    syntax.top_level_range(index)
}

/// The end of the block containing `at`, or of the following block when `at`
/// already sits on a block end; the document end past the last block.
// Retained for pointer block-selection wiring; unused until pointer
// hit-testing lands (see the module doc).
#[allow(dead_code)]
fn block_edge_forward(document: &DocumentSession, at: BufferOffset) -> BufferOffset {
    let syntax = document.syntax();
    let end = document.text().end();
    let at = at.min(end);
    let count = syntax.top_level_count();
    if count == 0 {
        return end;
    }
    let mut index = syntax.top_level_index_at(at).unwrap_or(count - 1);
    loop {
        let Some(range) = syntax.top_level_range(index) else {
            return end;
        };
        if at < range.end {
            return range.end;
        }
        if index + 1 >= count {
            return end;
        }
        index += 1;
    }
}

/// The start of the block containing `at`, or of the preceding block when
/// `at` sits on a block start; the document start before the first block.
// Retained for pointer block-selection wiring; unused until pointer
// hit-testing lands (see the module doc).
#[allow(dead_code)]
fn block_edge_backward(document: &DocumentSession, at: BufferOffset) -> BufferOffset {
    let syntax = document.syntax();
    let count = syntax.top_level_count();
    if count == 0 {
        return BufferOffset::ZERO;
    }
    let at = at.min(document.text().end());
    let mut index = syntax.top_level_index_at(at).unwrap_or(count - 1);
    loop {
        let Some(range) = syntax.top_level_range(index) else {
            return BufferOffset::ZERO;
        };
        if at > range.start {
            return range.start;
        }
        let Some(previous) = index.checked_sub(1) else {
            return BufferOffset::ZERO;
        };
        index = previous;
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use std::fs;

    use pica_buffer::{BufferMetadata, SelectionSet};
    use pica_editor::{PaneId, ProjectionPolicy};
    use tempfile::TempDir;

    use super::*;
    use crate::state::{MAIN_WINDOW_KEY, WindowHost, WorkbenchState};

    fn session(source: &str) -> (DocumentSession, PaneId) {
        let mut document = DocumentSession::new(
            Rope::from(source),
            BufferMetadata::default(),
            pica_workspace::WorkspaceConfig::default().dialect,
        );
        let pane = document.attach_pane();
        (document, pane)
    }

    fn raw_map(document: &DocumentSession) -> ViewportProjection {
        ViewportProjection::new(
            document.text(),
            document.syntax(),
            ProjectionPolicy::RawSource,
            &[],
            None,
        )
    }

    fn offset(at: usize) -> BufferOffset {
        BufferOffset::new(at)
    }

    fn horizontal(text: &Rope, map: &ViewportProjection, head: usize, motion: Motion) -> usize {
        horizontal_target(text, map, offset(head), motion)
            .unwrap()
            .get()
    }

    /// A one-file workspace with the only document open.
    fn workspace(source: &str) -> (TempDir, WorkbenchState, DocumentId) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("workspace");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("note.md"), source).unwrap();
        let mut state = WorkbenchState::open_for_tests(&root).unwrap();
        let id = state.open_markdown("note.md").unwrap();
        (temp, state, id)
    }

    fn selection_of(state: &WorkbenchState, id: DocumentId) -> SelectionSet {
        state.document_and_pane(id).unwrap().1.selections().clone()
    }

    #[test]
    fn grapheme_motion_steps_whole_cjk_emoji_and_combining_clusters() {
        let family_part = "👨\u{200d}👩\u{200d}👧\u{200d}👦";
        let source = format!("中{family_part}e\u{301}🙂");
        let (document, _) = session(&source);
        let text = document.text();
        let map = raw_map(&document);
        let family = 3 + family_part.len();
        let e_acute = family + 3;
        assert_eq!(horizontal(text, &map, 0, Motion::Right), 3);
        assert_eq!(horizontal(text, &map, 3, Motion::Right), family);
        assert_eq!(horizontal(text, &map, family, Motion::Right), e_acute);
        assert_eq!(horizontal(text, &map, e_acute, Motion::Right), text.len());
        assert_eq!(
            horizontal(text, &map, text.len(), Motion::Right),
            text.len()
        );
        assert_eq!(horizontal(text, &map, text.len(), Motion::Left), e_acute);
        assert_eq!(horizontal(text, &map, e_acute, Motion::Left), family);
        assert_eq!(horizontal(text, &map, family, Motion::Left), 3);
        assert_eq!(horizontal(text, &map, 3, Motion::Left), 0);
        assert_eq!(horizontal(text, &map, 0, Motion::Left), 0);
        for at in [0, 3, family, e_acute, text.len()] {
            assert!(text.is_grapheme_boundary(offset(at)), "{at}");
        }
    }

    #[test]
    fn word_motion_skips_gaps_and_stops_at_word_edges() {
        let source = "hello  big 世界";
        let (document, _) = session(source);
        let text = document.text();
        let map = raw_map(&document);
        assert_eq!(horizontal(text, &map, 0, Motion::WordRight), 5);
        assert_eq!(horizontal(text, &map, 5, Motion::WordRight), 10);
        assert_eq!(
            horizontal(text, &map, 10, Motion::WordRight),
            source.find("界").unwrap(),
            "word motion skips the gap and stops at the end of 世"
        );
        assert_eq!(
            horizontal(text, &map, source.find("界").unwrap(), Motion::WordRight),
            text.len()
        );
        assert_eq!(
            horizontal(text, &map, text.len(), Motion::WordRight),
            text.len()
        );
        assert_eq!(
            horizontal(text, &map, text.len(), Motion::WordLeft),
            source.find("界").unwrap(),
            "UAX #29 splits 世界 at an ideograph boundary"
        );
        assert_eq!(
            horizontal(text, &map, source.find("界").unwrap(), Motion::WordLeft),
            source.find("世界").unwrap()
        );
        assert_eq!(
            horizontal(text, &map, source.find("世界").unwrap(), Motion::WordLeft),
            7,
            "the previous word start is big's start, across the gap"
        );
        assert_eq!(horizontal(text, &map, 10, Motion::WordLeft), 7);
        assert_eq!(horizontal(text, &map, 7, Motion::WordLeft), 0);
        assert_eq!(
            horizontal(text, &map, 7, Motion::WordRight),
            10,
            "from a run of spaces, the next word boundary is the word's start"
        );
    }

    #[test]
    fn word_motion_never_lands_inside_a_family_emoji() {
        let source = "x 👨\u{200d}👩\u{200d}👧\u{200d}👦 y";
        let (document, _) = session(source);
        let text = document.text();
        let map = raw_map(&document);
        let mut at = BufferOffset::ZERO;
        let mut steps = 0;
        while at < text.end() {
            let next = horizontal_target(text, &map, at, Motion::WordRight).unwrap();
            assert!(next > at, "word motion must advance");
            assert!(
                text.is_grapheme_boundary(next),
                "{next:?} splits a family emoji"
            );
            at = next;
            steps += 1;
            assert!(steps < 10, "word motion must terminate");
        }
    }

    #[test]
    fn home_and_end_stop_before_crlf_and_handle_document_boundaries() {
        let source = "abc\r\ndef\r\n尾";
        let (document, _) = session(source);
        let text = document.text();
        let map = raw_map(&document);
        assert_eq!(text.len(), 13);
        assert_eq!(horizontal(text, &map, 2, Motion::LineEnd), 3);
        assert_eq!(horizontal(text, &map, 2, Motion::LineStart), 0);
        assert_eq!(horizontal(text, &map, 4, Motion::LineStart), 0);
        assert_eq!(horizontal(text, &map, 7, Motion::LineStart), 5);
        assert_eq!(horizontal(text, &map, 7, Motion::LineEnd), 8);
        assert_eq!(horizontal(text, &map, 7, Motion::DocStart), 0);
        assert_eq!(horizontal(text, &map, 7, Motion::DocEnd), 13);
        assert_eq!(horizontal(text, &map, 13, Motion::LineEnd), 13);
        assert_eq!(horizontal(text, &map, 13, Motion::LineStart), 10);
    }

    #[test]
    fn vertical_motion_keeps_the_grapheme_column_across_short_rows() {
        let source = "abc\r\ndef\r\nlonger行\r\nz";
        let (document, _) = session(source);
        let text = document.text();
        assert_eq!(text.line_range(0), Some(BufferOffset::ZERO..offset(3)));
        let goal = VerticalGoal::at(text, offset(3));
        assert_eq!(goal.graphemes, 3);
        let down = |at: usize| vertical_target(text, offset(at), false, goal).unwrap();
        let up = |at: usize| vertical_target(text, offset(at), true, goal).unwrap();
        assert_eq!(down(3), offset(8));
        assert_eq!(down(8), offset(13));
        assert_eq!(up(13), offset(8));
        assert_eq!(up(3), BufferOffset::ZERO);
        assert_eq!(
            vertical_target(text, text.end(), false, goal),
            Some(text.end())
        );
    }

    #[test]
    fn vertical_motion_counts_cjk_and_emoji_as_one_column_each() {
        let source = "中🙂x\r\nab";
        let (document, _) = session(source);
        let text = document.text();
        let goal = VerticalGoal::at(text, offset(7));
        assert_eq!(goal.graphemes, 2);
        let first = text.line_range(0).unwrap();
        assert_eq!(
            goal.offset_in(text, first.start, first.end),
            offset(7),
            "the goal reproduces the caret inside CJK text"
        );
        let below = vertical_target(text, offset(7), false, goal).unwrap();
        assert_eq!(below, offset(12), "row end clamps a short row");
        let back = vertical_target(text, below, true, goal).unwrap();
        assert_eq!(back, offset(7));
    }

    #[test]
    fn live_wysiwyg_folds_are_hopped_by_horizontal_motion() {
        let source = "x **b** y";
        let (document, _) = session(source);
        let text = document.text();
        let map = ViewportProjection::new(
            text,
            document.syntax(),
            ProjectionPolicy::LiveWysiwyg,
            &[],
            None,
        );
        assert_eq!(
            horizontal_target(text, &map, offset(2), Motion::Right),
            Some(offset(4)),
            "the opening ** is folded"
        );
        assert_eq!(
            horizontal_target(text, &map, offset(5), Motion::Right),
            Some(offset(7)),
            "the closing ** is folded"
        );
    }

    #[test]
    fn word_span_handles_cjk_combining_marks_and_emoji_units() {
        let source = "你好 world e\u{301}clair 🙂!";
        let (document, _) = session(source);
        let text = document.text();
        let e_acute = offset(source.find("e\u{301}").unwrap());
        let span = word_span(text, e_acute + 1).unwrap();
        assert_eq!(text.slice(span), "e\u{301}clair");
        let cjk = word_span(text, offset(3)).unwrap();
        assert_eq!(text.slice(cjk), "你好");
        let emoji_at = offset(source.find('🙂').unwrap());
        let emoji = word_span(text, emoji_at).unwrap();
        assert_eq!(text.slice(emoji), "🙂");
        let bang = word_span(text, offset(source.len() - 1)).unwrap();
        assert_eq!(text.slice(bang), "!");
    }

    #[test]
    fn apply_motion_moves_across_rows_and_extends_from_the_anchor() {
        let (_temp, mut state, id) = workspace("中🙂\r\nab");
        state
            .route(MAIN_WINDOW_KEY, |window| {
                assert!(window.apply_motion(Motion::Down, false));
                assert!(window.apply_motion(Motion::Down, false));
                assert!(!window.apply_motion(Motion::Down, false));
            })
            .unwrap();
        assert_eq!(
            selection_of(&state, id).primary().head,
            offset(11),
            "Down walks rows and then the document end"
        );
        state
            .route(MAIN_WINDOW_KEY, |window| {
                assert!(window.apply_motion(Motion::Up, false));
                assert_eq!(window.selected_text(), None);
            })
            .unwrap();
        assert_eq!(selection_of(&state, id).primary().head, offset(7));
        state
            .route(MAIN_WINDOW_KEY, |window| {
                assert!(window.apply_motion(Motion::Down, true));
            })
            .unwrap();
        let selection = selection_of(&state, id).primary();
        assert_eq!(selection.anchor, offset(7));
        assert_eq!(selection.head, offset(11));
        assert_eq!(state.selected_text().as_deref(), Some("\r\nab"));
        state
            .route(MAIN_WINDOW_KEY, |window| {
                assert!(window.apply_motion(Motion::DocStart, false));
            })
            .unwrap();
        assert_eq!(selection_of(&state, id).primary().head, BufferOffset::ZERO);
    }

    #[test]
    fn select_word_and_select_block_cover_unicode_and_cst_blocks() {
        let source = "第一段 e\u{301}clair 🙂\r\n\r\n第二段";
        let (_temp, mut state, id) = workspace(source);
        state
            .route(MAIN_WINDOW_KEY, |window| {
                let caret = offset(source.find("clair").unwrap() + 2);
                assert!(window.select_buffer_range(caret..caret, false));
                assert!(window.select_word(false));
            })
            .unwrap();
        assert_eq!(state.selected_text().as_deref(), Some("e\u{301}clair"));

        state
            .route(MAIN_WINDOW_KEY, |window| {
                assert!(window.apply_motion(Motion::DocStart, false));
                assert!(window.select_block(false, true));
            })
            .unwrap();
        let first = selection_of(&state, id).primary().range();
        assert_eq!(
            state.document_text(id).unwrap().slice(first.clone()),
            "第一段 e\u{301}clair 🙂\r\n",
            "a block range comes from the CST and includes its line ending"
        );

        state
            .route(MAIN_WINDOW_KEY, |window| {
                assert!(window.select_block(true, true));
            })
            .unwrap();
        let extended = selection_of(&state, id).primary().range();
        assert_eq!(extended.start, first.start);
        assert!(extended.end > first.end);

        state
            .route(MAIN_WINDOW_KEY, |window| {
                assert!(window.select_block(true, false));
                assert!(window.select_block(true, false));
            })
            .unwrap();
        assert_eq!(selection_of(&state, id).primary().head, BufferOffset::ZERO);
    }

    #[test]
    fn delete_selection_removes_cross_block_text_and_undo_restores_it() {
        let source = "a🙂\r\n\r\nb";
        let (_temp, mut state, id) = workspace(source);
        let range = BufferOffset::ZERO..offset(source.len());
        assert!(
            state
                .route(MAIN_WINDOW_KEY, |window| window.delete_selection(range))
                .unwrap()
        );
        assert_eq!(state.document_text(id).as_deref(), Some(""));
        assert!(state.is_dirty());
        assert!(state.undo());
        assert_eq!(state.document_text(id).as_deref(), Some(source));
    }

    #[test]
    fn an_explicit_goal_survives_short_rows_until_reset() {
        let source = "abcdef\r\nxy\r\nabcdef";
        let (_temp, mut state, id) = workspace(source);
        let text = Rope::from(state.document_text(id).unwrap().as_str());
        let goal = VerticalGoal::at(&text, offset(6));
        state
            .route(MAIN_WINDOW_KEY, |window| {
                assert!(window.select_buffer_range(offset(6)..offset(6), false));
                assert!(window.apply_motion_with_goal(Motion::Down, false, Some(goal)));
                assert!(window.apply_motion_with_goal(Motion::Down, false, Some(goal)));
            })
            .unwrap();
        assert_eq!(
            selection_of(&state, id).primary().head,
            offset(18),
            "the remembered column is restored on the long third row"
        );

        state
            .route(MAIN_WINDOW_KEY, |window| {
                assert!(window.select_buffer_range(offset(6)..offset(6), false));
                assert!(window.apply_motion(Motion::Down, false));
                assert!(window.apply_motion(Motion::Down, false));
            })
            .unwrap();
        assert_eq!(
            selection_of(&state, id).primary().head,
            offset(14),
            "without a stored goal, the short row's column is re-used"
        );
    }

    fn runtime(state: WorkbenchState) -> rune::Runtime<WorkbenchState> {
        let mut runtime =
            crate::window::app(state).headless_runtime((900.0, 650.0), rune::Env::new(true, 1.0));
        runtime.frame(0.0);
        runtime.click(crate::view::EDITOR_KEY);
        runtime.frame(1.0 / 60.0);
        runtime
    }

    /// Waits for the pick-read chain of a visual move (geometry, probe, land)
    /// to run its course over a few frames.
    fn settle(
        runtime: &mut rune::Runtime<WorkbenchState>,
        probe: impl Fn(&rune::Runtime<WorkbenchState>) -> bool,
    ) -> bool {
        for _ in 0..20 {
            runtime.frame(1.0 / 60.0);
            if probe(runtime) {
                return true;
            }
        }
        false
    }

    fn press(runtime: &mut rune::Runtime<WorkbenchState>, event: rune::KeyEvent) {
        runtime.key(event);
        runtime.frame(1.0 / 60.0);
    }

    fn primary(runtime: &rune::Runtime<WorkbenchState>, id: DocumentId) -> Selection {
        runtime
            .state
            .document_and_pane(id)
            .unwrap()
            .1
            .selections()
            .primary()
    }

    fn plain(key: rune::Key) -> rune::KeyEvent {
        key.into()
    }

    fn shifted(key: rune::Key) -> rune::KeyEvent {
        rune::KeyEvent {
            key,
            mods: rune::Mods {
                shift: true,
                ..rune::Mods::default()
            },
        }
    }

    /// Places a collapsed caret and repaints, so the next key's pick reads see
    /// the caret at its new position.
    fn place(runtime: &mut rune::Runtime<WorkbenchState>, id: DocumentId, at: usize) {
        runtime.update(|state, _| {
            let _ = state.select_buffer_range(offset(at)..offset(at), false);
        });
        assert_eq!(primary(runtime, id).head, offset(at));
        runtime.frame(1.0 / 60.0);
    }

    #[test]
    fn visual_down_moves_one_wrap_row_and_up_returns() {
        // One long logical line: logical Down would go to the document end,
        // visual Down must move exactly one wrap row.
        let line =
            "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi ".repeat(5);
        let len = line.len();
        let (_temp, state, id) = workspace(&line);
        let mut runtime = runtime(state);
        place(&mut runtime, id, 0);

        press(&mut runtime, plain(rune::Key::Down));
        let moved = settle(&mut runtime, |runtime| primary(runtime, id).head.get() != 0);
        assert!(moved, "Down never landed");
        let head = primary(&runtime, id).head.get();
        assert!(
            head > 0 && head < len,
            "Down moved to {head}; one visual row stays inside [0, {len})"
        );

        press(&mut runtime, plain(rune::Key::Up));
        let back = settle(&mut runtime, |runtime| primary(runtime, id).head.get() == 0);
        assert!(back, "Up did not return to the caret's origin");
        // Up from the first visual row of the first leaf goes to the document
        // start, which is where the caret already is: a claimed no-op.
        assert_eq!(primary(&runtime, id).head, BufferOffset::ZERO);
    }

    #[test]
    fn visual_motion_crosses_between_paragraphs_and_keeps_the_goal() {
        let source = "alpha bravo\r\n\r\ncharlie delta echo\r\n";
        let second = source.find("charlie").unwrap();
        let (_temp, state, id) = workspace(source);
        let mut runtime = runtime(state);
        place(&mut runtime, id, second);

        press(&mut runtime, plain(rune::Key::Up));
        let crossed = settle(&mut runtime, |runtime| {
            primary(runtime, id).head.get() < second
        });
        assert!(crossed, "Up never crossed into the first paragraph");

        press(&mut runtime, plain(rune::Key::Down));
        let back = settle(&mut runtime, |runtime| {
            primary(runtime, id).head.get() >= second
        });
        assert!(back, "Down never crossed back into the second paragraph");
        assert_eq!(
            primary(&runtime, id).head.get(),
            second,
            "the goal column is the row start both paragraphs were probed at"
        );
    }

    #[test]
    fn shift_visual_motion_extends_from_the_anchor_without_editing() {
        let second = "charlie delta echo foxtrot golf hotel india juliet kilo lima mike november \
                      oscar papa quebec romeo sierra tango uniform victor whisky xray yankee zulu";
        let source = format!("alpha bravo\r\n\r\n{second}\r\n");
        let caret = source.find("charlie").unwrap();
        let (_temp, state, id) = workspace(&source);
        let mut runtime = runtime(state);
        place(&mut runtime, id, caret);

        press(&mut runtime, shifted(rune::Key::Down));
        let moved = settle(&mut runtime, |runtime| {
            primary(runtime, id).head.get() != caret
        });
        assert!(moved, "Shift+Down never extended the selection");
        let selection = primary(&runtime, id);
        assert_eq!(selection.anchor.get(), caret, "the anchor stays put");
        assert!(
            selection.head.get() > caret,
            "the head moves into the next visual row of the wrapping paragraph"
        );
        assert_eq!(
            runtime.state.document_text(id).as_deref(),
            Some(source.as_str()),
            "motion is not an edit"
        );
    }

    #[test]
    fn visual_motion_lands_on_grapheme_boundaries() {
        // CJK, a combining mark, emoji and a CRLF line ending exercise the
        // boundary rules; the wrapped first paragraph has two visual rows.
        let source = "你好世界🙂e\u{301}阿尔法与贝塔伽马德尔塔一起排成足够长的一行以便换行显示视觉行\
                      移动测试字符边界\r\n\r\n尾🙂\r\n";
        let (_temp, state, id) = workspace(source);
        let mut runtime = runtime(state);
        place(&mut runtime, id, 0);
        press(&mut runtime, plain(rune::Key::Down));
        let moved = settle(&mut runtime, |runtime| primary(runtime, id).head.get() != 0);
        assert!(moved, "Down never landed");
        let text = runtime.state.document_text(id).unwrap();
        let rope = Rope::from(text.as_str());
        let head = primary(&runtime, id).head;
        assert!(
            rope.is_grapheme_boundary(head),
            "{head:?} splits a grapheme cluster"
        );
        assert!(text.is_char_boundary(head.get()), "{head:?} is not UTF-8");
    }

    fn element_rect(runtime: &rune::Runtime<WorkbenchState>, key: &str) -> [f32; 4] {
        runtime
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("expected presented element {key:?}"))
            .rect
    }

    #[test]
    fn trailing_enter_at_eof_renders_navigable_empty_line_in_live_and_raw_source() {
        for policy in [
            pica_editor::ProjectionPolicy::LiveWysiwyg,
            pica_editor::ProjectionPolicy::RawSource,
        ] {
            let (_temp, mut state, id) = workspace("alpha");
            state.set_projection(policy);
            let mut runtime = runtime(state);
            place(&mut runtime, id, "alpha".len());

            let before_leaf = element_rect(&runtime, "leaf-b0-0");
            assert!(
                runtime
                    .elements()
                    .iter()
                    .all(|e| e.key.as_deref() != Some(crate::view::TRAILING_CARET_KEY)),
                "{policy:?}: without a trailing newline there is no trailing empty line"
            );

            // Press Enter once at the end of `alpha`.
            press(&mut runtime, plain(rune::Key::Enter));
            runtime.frame(1.0 / 60.0);
            runtime.frame(1.0 / 60.0);

            assert_eq!(
                runtime.state.document_text(id).as_deref(),
                Some("alpha\n"),
                "{policy:?}: Rope bytes must remain exact `alpha\\n`"
            );
            assert_eq!(primary(&runtime, id).head, offset(6));

            let after_leaf = element_rect(&runtime, "leaf-b0-0");
            let trailing_rect = element_rect(&runtime, crate::view::TRAILING_CARET_KEY);
            let caret_rect = element_rect(&runtime, crate::view::EDITOR_CARET);
            assert!(
                trailing_rect[3] >= 16.0,
                "{policy:?}: trailing empty visual line must have non-zero line height: {trailing_rect:?}"
            );
            assert!(
                trailing_rect[1] >= after_leaf[1] + after_leaf[3] - 1.0,
                "{policy:?}: trailing empty line must sit below `alpha`: leaf={after_leaf:?} trailing={trailing_rect:?}"
            );
            assert!(
                caret_rect[1] >= trailing_rect[1] - 4.0
                    && caret_rect[1] + caret_rect[3] <= trailing_rect[1] + trailing_rect[3] + 4.0,
                "{policy:?}: EDITOR_CARET must sit on the new empty line, not on `alpha`: caret={caret_rect:?} trailing={trailing_rect:?} leaf={before_leaf:?}"
            );

            // Up navigates from the trailing empty line up into `alpha`.
            press(&mut runtime, plain(rune::Key::Up));
            assert!(
                settle(&mut runtime, |rt| primary(rt, id).head.get() < 6),
                "{policy:?}: Up from trailing empty line must land on `alpha`"
            );
            let up_head = primary(&runtime, id).head.get();
            assert!(up_head <= 5);

            // Down navigates back onto the visible trailing empty line (offset 6).
            press(&mut runtime, plain(rune::Key::Down));
            assert!(
                settle(&mut runtime, |rt| primary(rt, id).head.get() == 6),
                "{policy:?}: Down from `alpha` must reach the trailing empty line at offset 6"
            );

            // Left steps to end of `alpha` (5); Right steps back to the empty line (6).
            press(&mut runtime, plain(rune::Key::Left));
            runtime.frame(1.0 / 60.0);
            assert_eq!(primary(&runtime, id).head, offset(5));
            let caret_on_alpha = element_rect(&runtime, crate::view::EDITOR_CARET);
            assert!(
                caret_on_alpha[1] < trailing_rect[1],
                "{policy:?}: Left must move caret visually back onto `alpha`"
            );

            press(&mut runtime, plain(rune::Key::Right));
            runtime.frame(1.0 / 60.0);
            assert_eq!(primary(&runtime, id).head, offset(6));

            // Clicking the trailing empty line from `alpha` places caret at offset 6.
            place(&mut runtime, id, 0);
            let trailing_now = element_rect(&runtime, crate::view::TRAILING_CARET_KEY);
            let cx = trailing_now[0] + 6.0;
            let cy = trailing_now[1] + trailing_now[3] * 0.5;
            runtime.pointer_down(cx, cy);
            runtime.pointer_up(cx, cy);
            assert!(
                settle(&mut runtime, |rt| primary(rt, id).head.get() == 6),
                "{policy:?}: clicking trailing empty line must land at offset 6, got {:?}",
                primary(&runtime, id).head
            );
        }

        // Read-Only mode stays compact and omits the editable trailing empty line.
        let (_temp, mut state, _id) = workspace("alpha\n");
        state.set_projection(pica_editor::ProjectionPolicy::Reading);
        let runtime = runtime(state);
        assert!(
            runtime
                .elements()
                .iter()
                .all(|e| e.key.as_deref() != Some(crate::view::TRAILING_CARET_KEY)),
            "Read-Only mode must remain compact without an editable trailing line"
        );
    }

    #[test]
    fn trailing_enter_preserves_crlf_cjk_emoji_and_mid_doc_navigation() {
        // 1. CRLF + CJK + emoji at end-of-document in Live mode.
        let (_temp, mut state, id) = workspace("第一行\r\n中文🙂");
        state.set_projection(pica_editor::ProjectionPolicy::LiveWysiwyg);
        let mut rt1 = runtime(state);
        let before_len = "第一行\r\n中文🙂".len();
        place(&mut rt1, id, before_len);

        press(&mut rt1, plain(rune::Key::Enter));
        rt1.frame(1.0 / 60.0);
        rt1.frame(1.0 / 60.0);

        let expected = "第一行\r\n中文🙂\r\n";
        assert_eq!(rt1.state.document_text(id).as_deref(), Some(expected));
        assert_eq!(primary(&rt1, id).head, offset(expected.len()));
        let trailing_rect = element_rect(&rt1, crate::view::TRAILING_CARET_KEY);
        let caret_rect = element_rect(&rt1, crate::view::EDITOR_CARET);
        assert!(
            caret_rect[1] >= trailing_rect[1] - 4.0,
            "CRLF CJK/emoji trailing caret must sit on the new empty visual line"
        );

        // Left hops across CRLF in one step back to after `🙂`, Right returns to EOF.
        press(&mut rt1, plain(rune::Key::Left));
        rt1.frame(1.0 / 60.0);
        assert_eq!(primary(&rt1, id).head, offset(before_len));
        press(&mut rt1, plain(rune::Key::Right));
        rt1.frame(1.0 / 60.0);
        assert_eq!(primary(&rt1, id).head, offset(expected.len()));

        // Up lands on the `中文🙂` line (valid UTF-8 boundary), Down returns to EOF.
        press(&mut rt1, plain(rune::Key::Up));
        assert!(settle(&mut rt1, |rt| {
            primary(rt, id).head.get() < expected.len()
        }));
        let text = rt1.state.document_text(id).unwrap();
        assert!(text.is_char_boundary(primary(&rt1, id).head.get()));
        press(&mut rt1, plain(rune::Key::Down));
        assert!(settle(&mut rt1, |rt| {
            primary(rt, id).head.get() == expected.len()
        }));

        // 2. Mid-document Enter on `前🙂\r\n后` -> `前🙂\r\n\r\n后` (CRLF + CJK/emoji).
        let (_temp2, mut state2, id2) = workspace("前🙂\r\n后");
        state2.set_projection(pica_editor::ProjectionPolicy::LiveWysiwyg);
        let mut rt2 = runtime(state2);
        let end_first = "前🙂".len();
        place(&mut rt2, id2, end_first);
        press(&mut rt2, plain(rune::Key::Enter));
        rt2.frame(1.0 / 60.0);
        rt2.frame(1.0 / 60.0);

        let mid_expected = "前🙂\r\n\r\n后";
        assert_eq!(rt2.state.document_text(id2).as_deref(), Some(mid_expected));
        let blank_off = "前🙂\r\n".len();
        assert_eq!(primary(&rt2, id2).head, offset(blank_off));
        let top_rect = element_rect(&rt2, "leaf-b0-0");
        let blank_rect = element_rect(&rt2, "leaf-b1-0");
        let bot_rect = element_rect(&rt2, "leaf-b2-0");
        let mid_caret = element_rect(&rt2, crate::view::EDITOR_CARET);
        assert!(
            blank_rect[3] >= 16.0
                && blank_rect[1] >= top_rect[1] + top_rect[3] - 1.0
                && bot_rect[1] >= blank_rect[1] + blank_rect[3] - 1.0,
            "mid-doc blank line must lie strictly between top and bottom paragraphs: top={top_rect:?} blank={blank_rect:?} bot={bot_rect:?}"
        );
        assert!(
            mid_caret[1] >= blank_rect[1] - 4.0
                && mid_caret[1] + mid_caret[3] <= blank_rect[1] + blank_rect[3] + 4.0,
            "mid-doc caret must sit inside the visible blank line: caret={mid_caret:?} blank={blank_rect:?}"
        );

        // Up from blank line lands on `前🙂`, Down returns to blank line, Down again lands on `后`.
        press(&mut rt2, plain(rune::Key::Up));
        assert!(settle(&mut rt2, |rt| primary(rt, id2).head.get() < blank_off));
        press(&mut rt2, plain(rune::Key::Down));
        assert!(settle(&mut rt2, |rt| primary(rt, id2).head.get() == blank_off));
        press(&mut rt2, plain(rune::Key::Down));
        assert!(settle(&mut rt2, |rt| primary(rt, id2).head.get() > blank_off));
        press(&mut rt2, plain(rune::Key::Up));
        assert!(settle(&mut rt2, |rt| primary(rt, id2).head.get() == blank_off));
    }

    /// Issue #454: logical Up/Down, PageUp/PageDown, and visual landing must
    /// break undo coalescing without creating empty undo entries.
    #[test]
    fn vertical_motion_breaks_undo_coalescing_in_logical_and_visual_paths() {
        for policy in [ProjectionPolicy::RawSource, ProjectionPolicy::LiveWysiwyg] {
            // 1. Minimal repro: `a\nb`, type `x`, logical Down within coalescing window, type `y`.
            let (_temp, mut state, id) = workspace("a\nb");
            state.set_projection(policy);
            state
                .route(MAIN_WINDOW_KEY, |w| {
                    let _ = w.select_buffer_range(offset(0)..offset(0), false);
                    assert!(w.smart_insert_text("x"));
                    assert!(w.apply_key_motion(Motion::Down, false));
                    assert!(w.smart_insert_text("y"));
                })
                .unwrap();
            assert_eq!(state.document_text(id).as_deref(), Some("xa\nby"));
            assert!(state.undo());
            assert_eq!(
                state.document_text(id).as_deref(),
                Some("xa\nb"),
                "{policy:?}: first undo must only revert post-Down typing"
            );
            assert!(state.undo());
            assert_eq!(
                state.document_text(id).as_deref(),
                Some("a\nb"),
                "{policy:?}: second undo reverts pre-Down typing"
            );
            assert!(!state.undo(), "{policy:?}: no extra empty undo entries");

            // 2. Pure vertical motion creates zero undo entries; PageDown/PageUp + CJK/emoji also split.
            let (_temp_pg, mut state_pg, id_pg) = workspace("中\n行\n尾🙂");
            state_pg.set_projection(policy);
            state_pg
                .route(MAIN_WINDOW_KEY, |w| {
                    assert!(w.apply_key_motion(Motion::Down, false));
                    assert!(w.apply_key_motion(Motion::Up, false));
                })
                .unwrap();
            assert!(
                !state_pg.undo(),
                "{policy:?}: pure vertical motion must not create an empty undo entry"
            );
            state_pg
                .route(MAIN_WINDOW_KEY, |w| {
                    assert!(w.smart_insert_text("好"));
                    assert!(w.apply_key_motion(Motion::PageDown(2), false));
                    assert!(w.smart_insert_text("🎉"));
                })
                .unwrap();
            assert!(state_pg.undo());
            assert_eq!(
                state_pg.document_text(id_pg).as_deref(),
                Some("好中\n行\n尾🙂"),
                "{policy:?}: PageDown must break undo coalescing across CJK/emoji"
            );
            assert!(state_pg.undo());
            assert_eq!(
                state_pg.document_text(id_pg).as_deref(),
                Some("中\n行\n尾🙂")
            );

            // 3. Visual landing via Rune runtime breaks coalescing within the same window.
            let (_temp_vis, mut state_vis, id_vis) = workspace("a\n\nb");
            state_vis.set_projection(policy);
            let mut rt = runtime(state_vis);
            place(&mut rt, id_vis, 0);
            press(&mut rt, plain(rune::Key::Text("x".to_owned())));
            assert_eq!(rt.state.document_text(id_vis).as_deref(), Some("xa\n\nb"));
            press(&mut rt, plain(rune::Key::Down));
            assert!(
                settle(&mut rt, |r| primary(r, id_vis).head.get() > 2),
                "{policy:?}: visual Down must land on next block"
            );
            press(&mut rt, plain(rune::Key::Text("y".to_owned())));
            let after_second = rt.state.document_text(id_vis).unwrap();
            assert!(after_second.contains('y'));
            assert!(rt.state.undo());
            assert_eq!(
                rt.state.document_text(id_vis).as_deref(),
                Some("xa\n\nb"),
                "{policy:?}: first undo after visual Down must keep pre-motion `x`"
            );
            assert!(rt.state.undo());
            assert_eq!(
                rt.state.document_text(id_vis).as_deref(),
                Some("a\n\nb"),
                "{policy:?}: second undo reverts `x`"
            );
        }
    }

    /// Issue #457: multi-selection vertical motion preserves independent goal
    /// columns per caret across short lines, PageUp/PageDown, Shift-extend,
    /// CJK/emoji, and Raw/Live/Reading without falsely merging carets.
    #[test]
    fn multi_selection_vertical_motion_preserves_independent_goal_columns() {
        for policy in [
            ProjectionPolicy::RawSource,
            ProjectionPolicy::LiveWysiwyg,
            ProjectionPolicy::Reading,
        ] {
            // 1. Exact deterministic repro from #457: `abcdef\nabcdef`, carets at 1 and 5.
            let (_temp, mut state, id) = workspace("abcdef\nabcdef");
            state.set_projection(policy);
            state
                .route(MAIN_WINDOW_KEY, |w| {
                    let pane_id = w.window.active_pane_id(id).unwrap();
                    let pane = w
                        .workspace
                        .document_mut(id)
                        .unwrap()
                        .pane_mut(pane_id)
                        .unwrap();
                    pane.set_selections(SelectionSet::new(
                        Selection::caret(offset(1)),
                        [Selection::caret(offset(5))],
                    ));
                    assert!(w.apply_key_motion(Motion::Down, false));
                })
                .unwrap();
            let after = selection_of(&state, id);
            assert_eq!(
                after.selections(),
                &[Selection::caret(offset(8)), Selection::caret(offset(12))],
                "{policy:?}: carets must preserve independent columns (8 and 12) instead of merging at 8"
            );
            assert_eq!(after.primary_index(), 0);

            // 2. Recover independent columns through a shorter middle row, plus PageUp/PageDown & CJK/emoji.
            let source = "中🙂abcdef\r\n短\r\n中🙂abcdef";
            let (_temp2, mut state2, id2) = workspace(source);
            state2.set_projection(policy);
            let row0_c1 = "中".len(); // grapheme col 1
            let row0_c5 = "中🙂abc".len(); // grapheme col 5
            let row2_start = "中🙂abcdef\r\n短\r\n".len();
            let row2_c1 = row2_start + "中".len();
            let row2_c5 = row2_start + "中🙂abc".len();
            state2
                .route(MAIN_WINDOW_KEY, |w| {
                    let pane_id = w.window.active_pane_id(id2).unwrap();
                    let pane = w
                        .workspace
                        .document_mut(id2)
                        .unwrap()
                        .pane_mut(pane_id)
                        .unwrap();
                    pane.set_selections(SelectionSet::new(
                        Selection::caret(offset(row0_c1)),
                        [Selection::caret(offset(row0_c5))],
                    ));
                    // Down through short row `短`: both carets clamp to row 1 end (genuine merge on 1-char row),
                    // so first test a 2-char middle row where carets stay distinct and recover both columns!
                    assert!(w.apply_key_motion(Motion::PageDown(2), false));
                })
                .unwrap();
            let paged = selection_of(&state2, id2);
            assert_eq!(
                paged.selections(),
                &[
                    Selection::caret(offset(row2_c1)),
                    Selection::caret(offset(row2_c5))
                ],
                "{policy:?}: PageDown must preserve independent CJK/emoji columns"
            );
            state2
                .route(MAIN_WINDOW_KEY, |w| {
                    assert!(w.apply_key_motion(Motion::PageUp(2), false));
                })
                .unwrap();
            assert_eq!(
                selection_of(&state2, id2).selections(),
                &[
                    Selection::caret(offset(row0_c1)),
                    Selection::caret(offset(row0_c5))
                ]
            );

            // 3. Through shorter middle row (`ab`, len 2) keeping carets distinct and recovering col 1 & col 5.
            let (_temp3, mut state3, id3) = workspace("abcdef\nab\nabcdef");
            state3.set_projection(policy);
            state3
                .route(MAIN_WINDOW_KEY, |w| {
                    let pane_id = w.window.active_pane_id(id3).unwrap();
                    let pane = w
                        .workspace
                        .document_mut(id3)
                        .unwrap()
                        .pane_mut(pane_id)
                        .unwrap();
                    pane.set_selections(SelectionSet::new(
                        Selection::caret(offset(1)),
                        [Selection::caret(offset(5))],
                    ));
                    assert!(w.apply_key_motion(Motion::Down, false));
                })
                .unwrap();
            assert_eq!(
                selection_of(&state3, id3).selections(),
                &[Selection::caret(offset(8)), Selection::caret(offset(9))],
                "{policy:?}: on short row `ab`, col 1 lands at 8 and col 5 clamps to 9"
            );
            state3
                .route(MAIN_WINDOW_KEY, |w| {
                    assert!(w.apply_key_motion(Motion::Down, false));
                })
                .unwrap();
            assert_eq!(
                selection_of(&state3, id3).selections(),
                &[Selection::caret(offset(11)), Selection::caret(offset(15))],
                "{policy:?}: both carets recover their own columns (1 and 5) after the short row"
            );

            // 4. Extend selection preserves anchors and primary/secondary order.
            let (_temp4, mut state4, id4) = workspace("abcdef\n123456\nabcdef");
            state4.set_projection(policy);
            state4
                .route(MAIN_WINDOW_KEY, |w| {
                    let pane_id = w.window.active_pane_id(id4).unwrap();
                    let pane = w
                        .workspace
                        .document_mut(id4)
                        .unwrap()
                        .pane_mut(pane_id)
                        .unwrap();
                    // Primary at row 2 col 4, secondary at row 0 col 1.
                    pane.set_selections(SelectionSet::new(
                        Selection::caret(offset(18)),
                        [Selection::caret(offset(1))],
                    ));
                    assert!(w.apply_key_motion(Motion::Up, true));
                })
                .unwrap();
            let ext = selection_of(&state4, id4);
            assert_eq!(ext.selections().len(), 2);
            assert_eq!(ext.selections()[0], Selection::new(offset(1), offset(0)));
            assert_eq!(ext.selections()[1], Selection::new(offset(18), offset(11)));
            assert_eq!(ext.primary_index(), 1);
        }
    }

    /// Issue #458: visual goal x is bound to `(document, pane, dock_slot,
    /// projection, revision, head, layout_fingerprint)` and cleared on tab/
    /// projection switches so another document's x is never reused.
    #[test]
    fn visual_goal_is_scoped_by_document_pane_projection_and_layout() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("workspace");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("narrow.md"), "iiii\n\niiii\n").unwrap();
        fs::write(root.join("wide.md"), "WWWW\n\nWWWW\n").unwrap();

        let mut state = WorkbenchState::open_for_tests(&root).unwrap();
        let doc_a = state.open_markdown("narrow.md").unwrap();
        let doc_b = state.open_markdown("wide.md").unwrap();
        assert!(state.activate(doc_a));
        let mut rt = runtime(state);

        // Place caret at byte 1 in doc A (`i|iii`) and move visually Down across the blank line
        // to the second paragraph (`i|iii`, byte >= 6).
        place(&mut rt, doc_a, 1);
        press(&mut rt, plain(rune::Key::Down));
        assert!(settle(&mut rt, |r| primary(r, doc_a).head.get() >= 5));
        press(&mut rt, plain(rune::Key::Down));
        assert!(settle(&mut rt, |r| primary(r, doc_a).head.get() >= 6));
        let head_a = primary(&rt, doc_a).head;
        let goal_a = rt
            .state
            .view(Some(MAIN_WINDOW_KEY))
            .unwrap()
            .window
            .visual_goal
            .expect("visual_goal recorded in doc A");
        assert_eq!(goal_a.document, doc_a);
        assert_eq!(goal_a.head, head_a);

        // Position doc B's caret at the EXACT SAME numeric BufferOffset (`head_a`),
        // then switch active tab to doc B.
        rt.update(|s, _| {
            assert!(s.activate(doc_b));
            assert!(s.select_buffer_range(head_a..head_a, false));
        });
        rt.frame(1.0 / 60.0);
        assert!(
            rt.state
                .view(Some(MAIN_WINDOW_KEY))
                .unwrap()
                .window
                .visual_goal
                .is_none(),
            "activating another tab must clear previous document's visual_goal"
        );

        // Even if doc A's `VisualGoal` were somehow retained across a switch without clearing,
        // `prepare_visual` MUST reject it because document/pane/projection/layout_fingerprint differ.
        rt.update(|s, _| {
            s.route(MAIN_WINDOW_KEY, |w| {
                w.window.visual_goal = Some(goal_a);
            });
        });
        let prep_b = {
            let view = rt.state.view(Some(MAIN_WINDOW_KEY)).unwrap();
            match prepare_visual(&rt.state, &view, MAIN_WINDOW_KEY, true, false) {
                VisualOutcome::Prepared(prep) => *prep,
                _ => panic!("expected prepared visual move in doc B"),
            }
        };
        assert_eq!(
            prep_b.goal, None,
            "doc A's visual_goal must never match doc B even at identical BufferOffset {head_a:?}"
        );

        // Verify projection switch (`RawSource` <-> `LiveWysiwyg` <-> `Reading`) invalidates `VisualGoal`.
        let other_projection = if prep_b.fence.projection == ProjectionPolicy::RawSource {
            ProjectionPolicy::LiveWysiwyg
        } else {
            ProjectionPolicy::RawSource
        };
        let mut fake_same_doc_goal = VisualGoal {
            x: 123.0,
            document: prep_b.fence.document,
            pane: prep_b.fence.pane,
            dock_slot: prep_b.fence.dock_slot,
            projection: other_projection,
            revision: prep_b.fence.revision,
            head: head_a,
            layout_fingerprint: prep_b.fence.layout_fingerprint,
        };
        assert!(
            !fake_same_doc_goal.matches(&prep_b.fence, head_a),
            "{other_projection:?} goal must not match {:?} fence",
            prep_b.fence.projection
        );
        fake_same_doc_goal.projection = ProjectionPolicy::Reading;
        assert!(
            !fake_same_doc_goal.matches(&prep_b.fence, head_a),
            "Reading goal must not match {:?} fence",
            prep_b.fence.projection
        );
        fake_same_doc_goal.projection = prep_b.fence.projection;
        fake_same_doc_goal.layout_fingerprint ^= 1;
        assert!(
            !fake_same_doc_goal.matches(&prep_b.fence, head_a),
            "different font/scale/width layout_fingerprint must not match"
        );

        // Verify layout fingerprint changes when typography / display_scale / viewport width changes.
        let fp_before = visual_layout_fingerprint(&rt.state.view(Some(MAIN_WINDOW_KEY)).unwrap());
        rt.update(|s, _| {
            s.route(MAIN_WINDOW_KEY, |w| {
                w.window.display_scale = 2.0;
            });
        });
        let fp_scaled = visual_layout_fingerprint(&rt.state.view(Some(MAIN_WINDOW_KEY)).unwrap());
        assert_ne!(
            fp_before, fp_scaled,
            "display_scale change must invalidate visual layout fingerprint"
        );

        // Tab round-trip (B -> A) + Shift+Up extends selection from doc B's own measured caret x.
        rt.update(|s, _| {
            s.route(MAIN_WINDOW_KEY, |w| {
                w.window.display_scale = 1.0;
                w.window.visual_goal = None;
            });
        });
        press(&mut rt, shifted(rune::Key::Up));
        assert!(settle(&mut rt, |r| primary(r, doc_b).head < head_a));
        assert_eq!(primary(&rt, doc_b).anchor, head_a);
    }

    /// Issue #459: visual navigation maps Rune rendered bytes past ready inline
    /// math (`$...$`) through omission-aware segments to exact source offsets,
    /// matching pointer hit-testing and never landing inside omitted TeX.
    #[test]
    fn visual_motion_maps_inline_math_rendered_bytes_to_exact_source_offsets() {
        let source = "# 顶部第一行用于垂直下落对齐到后缀正文位置\n前缀 $x$ 后缀正文\n# 分隔标题\n前 $x$ 中 $y+z$ 尾🙂\n";
        let (_temp, mut state, id) = workspace(source);
        {
            let w = state.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
            w.settings_panel
                .set_plugin_enabled(pica_workbench::plugins::ids::MATH_PREVIEW, true);
            assert!(w.settings_panel.save());
        }
        state.set_projection(ProjectionPolicy::LiveWysiwyg);

        // Pre-warm inline math `$x$` and `$y+z$` into `MathStore` synchronously so
        // both the renderer and `prepare_visual` observe `Slot::Ready`.
        let (sheet, scale) = {
            let view = state.view(Some(MAIN_WINDOW_KEY)).unwrap();
            (
                crate::settings_host::applied_stylesheet(&view, false),
                view.window.display_scale.max(1.0),
            )
        };
        let math_size = sheet.inline_math_size(&pica_editor::LeafKind::Paragraph);
        let math_color = sheet
            .block_for_leaf(&pica_editor::LeafKind::Paragraph)
            .color;
        for body in ["x", "y+z"] {
            assert!(
                crate::rich_islands::math::inline_math_box_sized_mode(
                    &state.app.islands.math,
                    body,
                    false,
                    math_size,
                    math_color,
                    scale,
                    true,
                )
                .is_some(),
                "pre-warming inline math `{body}` must succeed"
            );
        }

        // Caret on heading 1 -> next leaf is `前缀 $x$ 后缀正文` (unrevealed, `$x$` omitted).
        state
            .route(MAIN_WINDOW_KEY, |w| {
                let _ = w.select_buffer_range(offset(0)..offset(0), false);
            })
            .unwrap();
        let prep = {
            let view = state.view(Some(MAIN_WINDOW_KEY)).unwrap();
            match prepare_visual(&state, &view, MAIN_WINDOW_KEY, false, false) {
                VisualOutcome::Prepared(prep) => *prep,
                _ => panic!("expected prepared visual move"),
            }
        };
        let math_leaf = prep.next.expect("paragraph 2 must be next leaf");
        let rope = Rope::from(source);
        let para2_start = source.find("前缀 $x$ 后缀正文").unwrap();
        let sep_start = source.find("# 分隔标题").unwrap();
        let suffix_start = para2_start + source[para2_start..].find("后缀正文").unwrap();
        let math_start = para2_start + source[para2_start..].find("$x$").unwrap();
        let math_end = math_start + "$x$".len();

        // Exact coordinate example from #459 updated for #496 (`El::inline_image`
        // keeps single-line formula bytes `$x$` in-place while drawing the raster over them):
        // Rendered text is `"前缀 $x$ 后缀正文"` (`"前缀 "` = 7, `"$x$"` = 3, `" "` = 1 -> `'后'` is byte 11).
        let rendered_at_hou = "前缀 ".len() + "$x$".len() + " ".len();
        assert_eq!(rendered_at_hou, 11);
        assert_eq!(
            math_leaf.rendered_len,
            "前缀 $x$ 后缀正文".len(),
            "VisualLeaf rendered_len must match in-place InlineImage text bytes"
        );
        let mapped = math_leaf.rendered_to_buffer(&rope, rendered_at_hou);
        assert_eq!(
            mapped,
            offset(suffix_start),
            "rendered byte 11 must map to source `'后'` ({suffix_start}), never inside `$x$` ({math_start}..{math_end})"
        );
        // Before formula: rendered byte 0 maps to start of paragraph 2 (`前`).
        assert_eq!(math_leaf.rendered_to_buffer(&rope, 0), offset(para2_start));

        // Multiple formulas + CJK/emoji in paragraph 3 (`前 $x$ 中 $y+z$ 尾🙂`).
        state
            .route(MAIN_WINDOW_KEY, |w| {
                assert!(w.select_buffer_range(offset(sep_start)..offset(sep_start), false));
            })
            .unwrap();
        let prep2 = {
            let view = state.view(Some(MAIN_WINDOW_KEY)).unwrap();
            match prepare_visual(&state, &view, MAIN_WINDOW_KEY, false, false) {
                VisualOutcome::Prepared(prep) => *prep,
                _ => panic!("expected prepared visual move from para 2"),
            }
        };
        let multi_leaf = prep2.next.expect("paragraph 3 must be next leaf");
        let zhong_rendered = "前 ".len() + "$x$".len() + " ".len();
        let wei_rendered = "前 ".len() + "$x$".len() + " 中 ".len() + "$y+z$".len() + " ".len();
        assert_eq!(
            multi_leaf.rendered_to_buffer(&rope, zhong_rendered),
            offset(source.find("中 $y+z$").unwrap())
        );
        assert_eq!(
            multi_leaf.rendered_to_buffer(&rope, wei_rendered),
            offset(source.find("尾🙂").unwrap())
        );

        // RawSource mode does NOT fold `$x$`: rendered_len equals full source line len.
        state.set_projection(ProjectionPolicy::RawSource);
        state
            .route(MAIN_WINDOW_KEY, |w| {
                let _ = w.select_buffer_range(offset(0)..offset(0), false);
            })
            .unwrap();
        let raw_prep = {
            let view = state.view(Some(MAIN_WINDOW_KEY)).unwrap();
            match prepare_visual(&state, &view, MAIN_WINDOW_KEY, false, false) {
                VisualOutcome::Prepared(prep) => *prep,
                _ => panic!("expected prepared visual move in RawSource"),
            }
        };
        assert_eq!(
            raw_prep.next.unwrap().rendered_len,
            "前缀 $x$ 后缀正文".len()
        );

        // Reading mode ALSO keeps single-line InlineImage bytes and maps rendered byte 9 to `suffix_start`.
        state.set_projection(ProjectionPolicy::Reading);
        let reading_prep = {
            let view = state.view(Some(MAIN_WINDOW_KEY)).unwrap();
            match prepare_visual(&state, &view, MAIN_WINDOW_KEY, false, false) {
                VisualOutcome::Prepared(prep) => *prep,
                _ => panic!("expected prepared visual move in Reading"),
            }
        };
        assert_eq!(
            reading_prep
                .next
                .unwrap()
                .rendered_to_buffer(&rope, rendered_at_hou),
            offset(suffix_start)
        );

        // Live runtime visual Down from end of paragraph 1 onto paragraph 2 lands past `$x$`,
        // never inside `$x$`.
        state.set_projection(ProjectionPolicy::LiveWysiwyg);
        let mut rt = runtime(state);
        let p1_target = source.find("后缀正文位置").unwrap();
        place(&mut rt, id, p1_target);
        press(&mut rt, plain(rune::Key::Down));
        assert!(
            settle(&mut rt, |r| primary(r, id).head.get() >= para2_start),
            "visual Down must cross into paragraph 2"
        );
        let landed = primary(&rt, id).head.get();
        assert!(
            landed >= suffix_start,
            "visual Down onto trailing text after `$x$` must land at/after `后缀正文` ({suffix_start}), not inside `$x$` ({math_start}..{math_end}); got {landed}"
        );
    }

    /// Issue #470: async visual motion callbacks carry a strict
    /// `(window, document, pane, dock_slot, projection, revision, layout)` fence
    /// so stale landings or fallbacks after tab/pane/projection/edit changes are
    /// dropped without mutating the new context.
    #[test]
    fn async_visual_motion_fence_drops_stale_callbacks_across_context_switches() {
        // 1. Tab switch mid-flight before async visual callbacks resolve must NOT move Doc B.
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("workspace");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("a.md"), "alpha one\n\nalpha two\n").unwrap();
        fs::write(root.join("b.md"), "bravo one\n\nbravo two\n").unwrap();
        let mut state = WorkbenchState::open_for_tests(&root).unwrap();
        let doc_a = state.open_markdown("a.md").unwrap();
        let doc_b = state.open_markdown("b.md").unwrap();
        assert!(state.activate(doc_a));
        let mut rt = runtime(state);
        place(&mut rt, doc_a, 0);

        // 1. Tab switch mid-flight (after Down dispatches on doc A and queues async reads,
        // before callbacks settle) must NOT move doc B OR doc A.
        let prep_a = {
            let view = rt.state.view(Some(MAIN_WINDOW_KEY)).unwrap();
            match prepare_visual(&rt.state, &view, MAIN_WINDOW_KEY, false, false) {
                VisualOutcome::Prepared(prep) => *prep,
                _ => panic!("expected prepared visual move on doc A"),
            }
        };
        // Dispatch visual Down on doc A and switch active tab to doc B BEFORE the queued
        // async `read_layout` callbacks flush.
        rt.update(|s, tx| {
            assert!(visual_key_motion(s, false, false, tx));
            assert!(s.activate(doc_b));
        });
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(
            primary(&rt, doc_b).head,
            offset(0),
            "stale doc A async callback must never move doc B's caret"
        );
        assert_eq!(
            primary(&rt, doc_a).head,
            offset(0),
            "stale doc A async callback must be dropped after switching away"
        );

        // Also directly test all 3 async callback paths (`resolve_geometry` missing geometry,
        // `fenced_legacy_visual`, and `land`) with stale `prep_a` while `doc_b` is active:
        rt.update(|s, tx| {
            resolve_geometry(s, &prep_a, &Geometry::default(), tx);
            fenced_legacy_visual(s, &prep_a, None, tx);
            land(s, &prep_a, VisualTarget::Edge, 10.0, tx);
        });
        for _ in 0..5 {
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(
            primary(&rt, doc_b).head,
            offset(0),
            "missing-geometry fallback, fenced fallback, and land must all drop stale doc A prep"
        );

        // 2. Projection switch (`LiveWysiwyg` -> `RawSource`) mid-flight keeps revision and head
        // identical, yet the fence MUST drop the stale Live landing/fallback.
        rt.update(|s, _| {
            assert!(s.activate(doc_a));
            s.set_projection(ProjectionPolicy::LiveWysiwyg);
        });
        rt.frame(1.0 / 60.0);
        place(&mut rt, doc_a, 0);
        rt.update(|s, tx| {
            assert!(visual_key_motion(s, false, true, tx));
            s.set_projection(ProjectionPolicy::RawSource);
        });
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(
            primary(&rt, doc_a),
            Selection::caret(offset(0)),
            "stale Shift+Down callback must be dropped after projection switch"
        );

        // 3. Same-document split pane switch mid-flight: fence detects `PaneId`/`dock_slot` change.
        rt.update(|s, _| {
            s.route(MAIN_WINDOW_KEY, |w| {
                let first_slot = w.window.sub.dock.active_pane;
                let second_slot = w
                    .window
                    .sub
                    .dock
                    .split_pane(first_slot, rune_kit::DockEdge::Right)
                    .expect("split pane");
                // Attach a second independent PaneId for `doc_a` in `second_slot`.
                if let Some(new_pane_id) = w.workspace.document_mut(doc_a).map(|d| d.attach_pane())
                    && let Some(pane) = w.window.sub.dock.panes.get_mut(&second_slot)
                {
                    pane.open_tab(crate::dock::PaneTab::Document(doc_a), false, None);
                    pane.editor_panes.insert(doc_a, new_pane_id);
                }
                w.window.sub.dock.active_pane = first_slot;
            });
        });
        rt.frame(1.0 / 60.0);
        place(&mut rt, doc_a, 0);
        let second_slot = rt
            .state
            .view(Some(MAIN_WINDOW_KEY))
            .unwrap()
            .window
            .sub
            .dock
            .panes
            .keys()
            .copied()
            .find(|&slot| {
                slot != rt
                    .state
                    .view(Some(MAIN_WINDOW_KEY))
                    .unwrap()
                    .window
                    .sub
                    .dock
                    .active_pane
            })
            .expect("second split pane slot");
        rt.update(|s, tx| {
            assert!(visual_key_motion(s, false, false, tx));
            s.route(MAIN_WINDOW_KEY, |w| {
                w.window.sub.dock.active_pane = second_slot;
            });
        });
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(
            primary(&rt, doc_a).head,
            offset(0),
            "stale split-pane async callback must never move the newly focused pane's caret"
        );
    }

    /// Issue #471: virtualized (> 64 blocks) visual motion crossing an unmounted
    /// overscan boundary must mount/recover and advance cleanly on Down, Up,
    /// Shift-extend, empty blocks, and wrapped lines without mounting all blocks.
    #[test]
    fn virtualized_overscan_boundary_visual_motion_recovers_down_up_and_extend() {
        let mut source = String::new();
        for i in 0..120 {
            if i % 15 == 7 {
                // Long wrapped paragraph to verify multi-row wrap behaviour at boundaries.
                source.push_str(&format!(
                    "Block {i:03} alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma tau upsilon.\n\n"
                ));
            } else {
                source.push_str(&format!("Block {i:03} content line.\n\n"));
            }
        }
        let (_temp, mut state, id) = workspace(&source);
        state.set_projection(ProjectionPolicy::LiveWysiwyg);
        let mut rt = runtime(state);
        rt.frame(1.0 / 60.0);

        let block_count = rt
            .state
            .workspace()
            .document(id)
            .unwrap()
            .syntax()
            .top_level_count();
        assert!(
            block_count > 64,
            "test document must engage virtualization (> 64 blocks), got {block_count}"
        );

        let mounted_leaf_blocks = |rt: &rune::Runtime<WorkbenchState>| -> Vec<usize> {
            let mut indices: Vec<usize> = rt
                .elements()
                .iter()
                .filter_map(|e| {
                    let k = e.key.as_deref()?;
                    let rest = k.strip_prefix("leaf-b")?;
                    let (blk, leaf) = rest.split_once('-')?;
                    (leaf == "0").then(|| blk.parse::<usize>().ok()).flatten()
                })
                .collect();
            indices.sort_unstable();
            indices.dedup();
            indices
        };

        let initial_mounted = mounted_leaf_blocks(&rt);
        assert!(
            !initial_mounted.is_empty() && initial_mounted.len() < block_count,
            "virtualization must mount only visible + overscan blocks, got {}/{}",
            initial_mounted.len(),
            block_count
        );
        let boundary_blk = *initial_mounted.last().unwrap();
        assert!(
            boundary_blk + 1 < block_count,
            "need an unmounted neighbour past overscan boundary {boundary_blk}"
        );
        assert!(
            !initial_mounted.contains(&(boundary_blk + 1)),
            "block {} must initially be unmounted beyond overscan",
            boundary_blk + 1
        );

        // Place caret at the last mounted overscan-boundary block WITHOUT scrolling it into view
        // so `boundary_blk + 1` remains strictly unmounted when Down fires.
        let boundary_range = rt
            .state
            .workspace()
            .document(id)
            .unwrap()
            .syntax()
            .top_level_range(boundary_blk)
            .unwrap();
        let next_range = rt
            .state
            .workspace()
            .document(id)
            .unwrap()
            .syntax()
            .top_level_range(boundary_blk + 1)
            .unwrap();
        rt.update(|s, _| {
            assert!(s.select_buffer_range(boundary_range.start..boundary_range.start, false));
        });
        rt.frame(1.0 / 60.0);
        assert!(
            !mounted_leaf_blocks(&rt).contains(&(boundary_blk + 1)),
            "neighbour block {} must still be unmounted right before pressing Down",
            boundary_blk + 1
        );

        // Press Down across the unmounted overscan boundary: must NOT return permanent Stay!
        press(&mut rt, plain(rune::Key::Down));
        assert!(
            settle(&mut rt, |r| primary(r, id).head >= next_range.start),
            "Down at overscan boundary {boundary_blk} must advance into unmounted block {} (range {next_range:?}), got {:?}",
            boundary_blk + 1,
            primary(&rt, id).head
        );
        // Verify virtualization is still preserved (never mounts the whole document).
        let after_down_mounted = mounted_leaf_blocks(&rt);
        assert!(
            after_down_mounted.len() < block_count,
            "recovering across overscan must preserve virtualization ({}/{})",
            after_down_mounted.len(),
            block_count
        );

        // Subsequent Down continues advancing into the following block.
        let after_first_down = primary(&rt, id).head;
        press(&mut rt, plain(rune::Key::Down));
        assert!(
            settle(&mut rt, |r| primary(r, id).head > after_first_down),
            "consecutive Down after overscan recovery must keep advancing"
        );

        // Up symmetry + Shift-extend across top overscan boundary: scroll deep into doc so block 0
        // is evicted, place caret at the first mounted block whose previous block is unmounted.
        let deep_blk = block_count - 15;
        let deep_vrow = crate::view::virtual_row_key(id, deep_blk, block_count).unwrap();
        rt.update(|_, tx| {
            tx.scroll_center_in_instant("document-scroll", deep_vrow);
        });
        rt.frame(1.0 / 60.0);
        rt.frame(1.0 / 60.0);
        let deep_mounted = mounted_leaf_blocks(&rt);
        let top_boundary_blk = *deep_mounted.first().unwrap();
        assert!(
            top_boundary_blk > 0 && !deep_mounted.contains(&(top_boundary_blk - 1)),
            "expected an unmounted previous block above top overscan boundary {top_boundary_blk}"
        );
        let top_range = rt
            .state
            .workspace()
            .document(id)
            .unwrap()
            .syntax()
            .top_level_range(top_boundary_blk)
            .unwrap();
        rt.update(|s, _| {
            assert!(s.select_buffer_range(top_range.start..top_range.start, false));
        });
        rt.frame(1.0 / 60.0);

        press(&mut rt, shifted(rune::Key::Up));
        assert!(
            settle(&mut rt, |r| primary(r, id).head < top_range.start),
            "Shift+Up at top overscan boundary {top_boundary_blk} must extend into unmounted block {}, got {:?}",
            top_boundary_blk - 1,
            primary(&rt, id)
        );
        assert_eq!(
            primary(&rt, id).anchor,
            top_range.start,
            "Shift+Up across overscan boundary must preserve selection anchor"
        );
    }

    #[test]
    fn multi_enter_blank_lines_have_monotonic_caret_y_stable_layout_column_memory_and_clicks() {
        for policy in [ProjectionPolicy::LiveWysiwyg, ProjectionPolicy::RawSource] {
            // 1. Pressing Enter 4 times at EOF must advance caret Y monotonically on EVERY
            //    Enter (including Enter #2!), and Up/Down must move strictly monotonically
            //    with zero direction inversion and zero block height explosion.
            {
                let (_tmp, mut state, id) = workspace("alpha");
                state.set_projection(policy);
                let mut rt = runtime(state);
                place(&mut rt, id, 5);
                let mut enter_ys = vec![element_rect(&rt, crate::view::EDITOR_CARET)[1]];
                for i in 1..=4 {
                    press(&mut rt, plain(rune::Key::Enter));
                    rt.frame(1.0 / 60.0);
                    rt.frame(1.0 / 60.0);
                    assert_eq!(primary(&rt, id).head, offset(5 + i));
                    let y = element_rect(&rt, crate::view::EDITOR_CARET)[1];
                    let prev_y = *enter_ys.last().unwrap();
                    assert!(
                        y > prev_y + 16.0,
                        "{policy:?}: Enter #{i} must advance caret by a full line (prev_y={prev_y}, y={y})"
                    );
                    enter_ys.push(y);
                }

                // Step Up 4 times: caret Y must strictly DECREASE every press and match enter_ys.
                let expected_up_heads = [8, 7, 6, 0];
                let mut prev_y = *enter_ys.last().unwrap();
                for (step, &expected_head) in expected_up_heads.iter().enumerate() {
                    press(&mut rt, plain(rune::Key::Up));
                    assert!(
                        settle(&mut rt, |r| primary(r, id).head == offset(expected_head)),
                        "{policy:?}: EOF Up #{} expected head {expected_head}, got {:?}",
                        step + 1,
                        primary(&rt, id).head
                    );
                    let y = element_rect(&rt, crate::view::EDITOR_CARET)[1];
                    assert!(
                        y < prev_y - 16.0,
                        "{policy:?}: EOF Up #{} must move caret strictly UP (prev_y={prev_y}, y={y})",
                        step + 1
                    );
                    prev_y = y;
                }

                // Step Down 4 times: caret Y must strictly INCREASE every press back to EOF.
                let expected_down_heads = [6, 7, 8, 9];
                for (step, &expected_head) in expected_down_heads.iter().enumerate() {
                    press(&mut rt, plain(rune::Key::Down));
                    assert!(
                        settle(&mut rt, |r| primary(r, id).head == offset(expected_head)),
                        "{policy:?}: EOF Down #{} expected head {expected_head}, got {:?}",
                        step + 1,
                        primary(&rt, id).head
                    );
                    let y = element_rect(&rt, crate::view::EDITOR_CARET)[1];
                    assert!(
                        y > prev_y + 16.0,
                        "{policy:?}: EOF Down #{} must move caret strictly DOWN (prev_y={prev_y}, y={y})",
                        step + 1
                    );
                    prev_y = y;
                }
            }

            // 2. Mid-document multi-blank (`alpha\n\n\n\nbeta`): zero layout shift on `beta`,
            //    monotonic Y on every step, and horizontal column memory (`visual_goal`) survives
            //    crossing all 3 blank lines both Down (`alpha|` -> `beta|`) and Up (`beta|` -> `alpha|`).
            {
                let (_tmp, mut state, id) = workspace("alpha\n\n\n\nbeta");
                state.set_projection(policy);
                let mut rt = runtime(state);
                place(&mut rt, id, 5);
                let b0_y0 = element_rect(&rt, "leaf-b0-0")[1];
                let b2_y0 = element_rect(&rt, "leaf-b2-0")[1];
                let mut prev_y = element_rect(&rt, crate::view::EDITOR_CARET)[1];

                for &expected_head in &[6, 7, 8, 13] {
                    press(&mut rt, plain(rune::Key::Down));
                    assert!(
                        settle(&mut rt, |r| primary(r, id).head == offset(expected_head)),
                        "{policy:?}: MID Down expected head {expected_head}, got {:?}",
                        primary(&rt, id).head
                    );
                    let y = element_rect(&rt, crate::view::EDITOR_CARET)[1];
                    assert!(
                        y > prev_y + 16.0,
                        "{policy:?}: MID Down must move caret strictly DOWN (prev_y={prev_y}, y={y})"
                    );
                    assert!(
                        (element_rect(&rt, "leaf-b0-0")[1] - b0_y0).abs() < 0.5
                            && (element_rect(&rt, "leaf-b2-0")[1] - b2_y0).abs() < 0.5,
                        "{policy:?}: crossing blank lines must never bounce surrounding paragraphs"
                    );
                    prev_y = y;
                }

                for &expected_head in &[8, 7, 6, 5] {
                    press(&mut rt, plain(rune::Key::Up));
                    assert!(
                        settle(&mut rt, |r| primary(r, id).head == offset(expected_head)),
                        "{policy:?}: MID Up expected head {expected_head}, got {:?}",
                        primary(&rt, id).head
                    );
                    let y = element_rect(&rt, crate::view::EDITOR_CARET)[1];
                    assert!(
                        y < prev_y - 16.0,
                        "{policy:?}: MID Up must move caret strictly UP (prev_y={prev_y}, y={y})"
                    );
                    assert!(
                        (element_rect(&rt, "leaf-b2-0")[1] - b2_y0).abs() < 0.5,
                        "{policy:?}: stepping Up into blank lines must never shift `beta`"
                    );
                    prev_y = y;
                }

                // Typing on a blank line (`head = 7`) must not shift `beta` vertically!
                place(&mut rt, id, 7);
                press(&mut rt, plain(rune::Key::Text("mid".to_owned())));
                rt.frame(1.0 / 60.0);
                rt.frame(1.0 / 60.0);
                assert_eq!(
                    rt.state.document_text(id).as_deref(),
                    Some("alpha\n\nmid\n\nbeta")
                );
                let beta_after_type = rt
                    .elements()
                    .into_iter()
                    .find(|e| e.text.as_deref() == Some("beta"))
                    .expect("beta leaf after typing")
                    .rect[1];
                assert!(
                    (beta_after_type - b2_y0).abs() < 0.5,
                    "{policy:?}: typing on a blank line must keep `beta` anchored (before={b2_y0}, after={beta_after_type})"
                );
            }

            // 3. Single blank line (`alpha\n\nbeta`): zero paragraph bounce and monotonic Y.
            {
                let (_tmp, mut state, id) = workspace("alpha\n\nbeta");
                state.set_projection(policy);
                let mut rt = runtime(state);
                place(&mut rt, id, 5);
                let b2_y0 = element_rect(&rt, "leaf-b2-0")[1];
                let y0 = element_rect(&rt, crate::view::EDITOR_CARET)[1];

                press(&mut rt, plain(rune::Key::Down));
                assert!(settle(&mut rt, |r| primary(r, id).head == offset(6)));
                let y1 = element_rect(&rt, crate::view::EDITOR_CARET)[1];
                assert!(y1 > y0 + 16.0);
                assert!((element_rect(&rt, "leaf-b2-0")[1] - b2_y0).abs() < 0.5);

                press(&mut rt, plain(rune::Key::Down));
                assert!(settle(&mut rt, |r| primary(r, id).head == offset(11)));
                let y2 = element_rect(&rt, crate::view::EDITOR_CARET)[1];
                assert!(y2 > y1 + 16.0);
                assert!((element_rect(&rt, "leaf-b2-0")[1] - b2_y0).abs() < 0.5);
            }

            // 4. Clicking directly inside any blank line between `alpha` and `beta` lands there.
            {
                let (_tmp, mut state, id) = workspace("alpha\n\n\n\nbeta");
                state.set_projection(policy);
                let mut rt = runtime(state);
                place(&mut rt, id, 0);
                let b0 = element_rect(&rt, "leaf-b0-0");
                let b2 = element_rect(&rt, "leaf-b2-0");
                let mid_y = (b0[1] + b0[3] + b2[1]) * 0.5;
                rt.pointer_down(b0[0] + 10.0, mid_y);
                rt.pointer_up(b0[0] + 10.0, mid_y);
                assert!(
                    settle(&mut rt, |r| primary(r, id).head == offset(7)),
                    "{policy:?}: clicking middle blank line must land at offset 7, got {:?}",
                    primary(&rt, id).head
                );
            }

            // 5. CRLF multi-blank (`alpha\r\n\r\n\r\n\r\nbeta`) preserves exact CRLF row starts
            //    and column memory in both directions.
            {
                let (_tmp, mut state, id) = workspace("alpha\r\n\r\n\r\n\r\nbeta");
                state.set_projection(policy);
                let mut rt = runtime(state);
                place(&mut rt, id, 5);
                for &expected in &[7, 9, 11, 17] {
                    press(&mut rt, plain(rune::Key::Down));
                    assert!(
                        settle(&mut rt, |r| primary(r, id).head == offset(expected)),
                        "{policy:?}: CRLF Down expected {expected}, got {:?}",
                        primary(&rt, id).head
                    );
                }
                for &expected in &[11, 9, 7, 5] {
                    press(&mut rt, plain(rune::Key::Up));
                    assert!(
                        settle(&mut rt, |r| primary(r, id).head == offset(expected)),
                        "{policy:?}: CRLF Up expected {expected}, got {:?}",
                        primary(&rt, id).head
                    );
                }
            }

            // 6. Blank lines containing spaces (`alpha\n   \n\n  \nbeta`), loose lists,
            //    and empty blockquote lines all step cleanly without stalling.
            {
                let (_tmp, mut state, id) = workspace("alpha\n   \n\n  \nbeta");
                state.set_projection(policy);
                let mut rt = runtime(state);
                place(&mut rt, id, 5);
                let mut prev = primary(&rt, id).head.get();
                for step in 1..=4 {
                    press(&mut rt, plain(rune::Key::Down));
                    assert!(
                        settle(&mut rt, |r| primary(r, id).head.get() > prev),
                        "{policy:?}: whitespace-blank Down #{step} stalled at {prev}"
                    );
                    prev = primary(&rt, id).head.get();
                }
                assert_eq!(prev, "alpha\n   \n\n  \nbeta".len());
            }

            // 7. Rapid consecutive Up/Down presses (back-to-back without settling frames)
            //    must queue sequentially and NEVER drop keypresses, both inside prose and
            //    across multiple blank lines (and with Shift-selection!).
            {
                let (_tmp, mut state, id) = workspace("line1\nline2\nline3\nline4\nline5");
                state.set_projection(policy);
                let mut rt = runtime(state);
                place(&mut rt, id, 3);
                press(&mut rt, plain(rune::Key::Down));
                press(&mut rt, plain(rune::Key::Down));
                press(&mut rt, plain(rune::Key::Down));
                assert!(
                    settle(&mut rt, |r| primary(r, id).head == offset(21)),
                    "{policy:?}: rapid 3x Down must reach line 4 (offset 21), got {:?}",
                    primary(&rt, id).head
                );

                // Rapid 3x Up returns cleanly to line 1 (offset 3).
                press(&mut rt, plain(rune::Key::Up));
                press(&mut rt, plain(rune::Key::Up));
                press(&mut rt, plain(rune::Key::Up));
                assert!(
                    settle(&mut rt, |r| primary(r, id).head == offset(3)),
                    "{policy:?}: rapid 3x Up must return to line 1 (offset 3), got {:?}",
                    primary(&rt, id).head
                );

                // Rapid 4x Shift+Down across blank lines extends selection cleanly.
                let (_tmp2, mut state2, id2) = workspace("alpha\n\n\n\nbeta");
                state2.set_projection(policy);
                let mut rt2 = runtime(state2);
                place(&mut rt2, id2, 2);
                for _ in 0..4 {
                    press(&mut rt2, shifted(rune::Key::Down));
                }
                assert!(
                    settle(&mut rt2, |r| primary(r, id2).head >= offset(9)),
                    "{policy:?}: rapid 4x Shift+Down across blank lines must reach `beta`, got {:?}",
                    primary(&rt2, id2)
                );
                assert_eq!(primary(&rt2, id2).anchor, offset(2));
            }
        }

        // 8. Read-Only (`Reading`) mode still collapses single BlankLines separators cleanly.
        {
            let (_tmp, mut state, _id) = workspace("alpha\n\nbeta");
            state.set_projection(ProjectionPolicy::Reading);
            let rt = runtime(state);
            assert!(
                rt.elements()
                    .iter()
                    .any(|e| e.key.as_deref() == Some("blank-sep-b1-0")),
                "Reading mode must keep compact collapsed BlankLines separator"
            );
        }
    }

    #[test]
    fn issue_498_multi_hop_seek_skips_non_text_blocks_and_aligns_2d_table_columns() {
        // 1. Entering a 3-column Live 2D table from above (Down) and below (Up)
        //    preserves `goal_x` and lands directly in the horizontally matching column.
        let tbl_src = "\
0123456789 0123456789 0123456789 col2

| Col0 | Col1 | Col2 |
| --- | --- | --- |
| val0 | val1 | val2 |

0123456789 0123456789 0123456789 col2";
        let (_tmp, mut state, id) = workspace(tbl_src);
        state.set_projection(ProjectionPolicy::LiveWysiwyg);
        let mut rt = runtime(state);

        let col2_hdr_start = tbl_src.find("Col2").unwrap();
        let col2_hdr_end = col2_hdr_start + "Col2".len();
        let col2_val_start = tbl_src.find("val2").unwrap();
        let col2_val_end = col2_val_start + "val2".len();

        // Start near the right end of paragraph 0 (aligned above Column 2).
        let top_right = tbl_src.find("col2").unwrap() + 3;
        place(&mut rt, id, top_right);
        // Step Down across blank line (block 1) and into table header row (block 2).
        press(&mut rt, plain(rune::Key::Down));
        assert!(
            settle(&mut rt, |r| primary(r, id).head > offset(top_right)),
            "first Down should move to blank separator"
        );
        press(&mut rt, plain(rune::Key::Down));
        assert!(
            settle(&mut rt, |r| {
                let h = primary(r, id).head.get();
                h >= col2_hdr_start && h <= col2_hdr_end
            }),
            "Down into Live 2D table at right goal_x must land in column 2 header ({col2_hdr_start}..={col2_hdr_end}), got {:?}",
            primary(&rt, id).head
        );

        // Now start near the right end of the concluding paragraph and step Up into column 2 body cell.
        let bot_right = tbl_src.rfind("col2").unwrap() + 3;
        place(&mut rt, id, bot_right);
        press(&mut rt, plain(rune::Key::Up));
        assert!(
            settle(&mut rt, |r| primary(r, id).head < offset(bot_right)),
            "first Up should move to blank separator"
        );
        press(&mut rt, plain(rune::Key::Up));
        assert!(
            settle(&mut rt, |r| {
                let h = primary(r, id).head.get();
                h >= col2_val_start && h <= col2_val_end
            }),
            "Up into Live 2D table at right goal_x must land in column 2 body ({col2_val_start}..={col2_val_end}), got {:?}",
            primary(&rt, id).head
        );

        // 2. Multi-hop seek cleanly skips consecutive non-text thematic breaks while
        //    preserving horizontal `goal_x` (never stalling or collapsing to col 0).
        let hr_src = "top line keeps column\n***\n___\n---\nbottom line keeps column";
        let (_tmp2, mut state2, id2) = workspace(hr_src);
        state2.set_projection(ProjectionPolicy::LiveWysiwyg);
        let mut rt2 = runtime(state2);
        let start_col = hr_src.find("keeps").unwrap();
        let bottom_start = hr_src.find("bottom line").unwrap();
        let bottom_keeps = hr_src.rfind("keeps").unwrap();
        place(&mut rt2, id2, start_col);
        press(&mut rt2, plain(rune::Key::Down));
        assert!(
            settle(&mut rt2, |r| primary(r, id2).head.get() >= bottom_start),
            "Down across 3 consecutive non-text thematic breaks must skip to bottom paragraph (>= {bottom_start}), got {:?}",
            primary(&rt2, id2).head
        );
        let landed = primary(&rt2, id2).head.get();
        assert!(
            landed.abs_diff(bottom_keeps) <= 6,
            "multi-hop skip over thematic breaks must preserve horizontal goal_x near {bottom_keeps}, got {landed}"
        );
    }

    #[test]
    fn issue_499_soft_wrap_affinity_visual_line_edges_and_tall_inline_math_navigation() {
        // 1. Soft-wrapped English & CJK paragraphs: End on wrapped line 0 stays
        //    visually on line 0 (`CaretAffinity::Upstream`) and Down moves strictly
        //    to line 1 (never skipping to line 2), while Home moves to line 1 start.
        let wrapped_en = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma tau upsilon phi chi psi omega alpha beta gamma delta";
        let (_tmp, mut state, id) = workspace(wrapped_en);
        state.set_projection(ProjectionPolicy::LiveWysiwyg);
        let mut rt = runtime(state);

        place(&mut rt, id, 2);
        let line0_y = element_rect(&rt, crate::view::EDITOR_CARET)[1];
        let end_key = if cfg!(any(target_os = "macos", target_os = "ios")) {
            rune::KeyEvent {
                key: rune::Key::Right,
                mods: rune::Mods {
                    cmd: true,
                    ..rune::Mods::default()
                },
            }
        } else {
            plain(rune::Key::End)
        };
        let home_key = if cfg!(any(target_os = "macos", target_os = "ios")) {
            rune::KeyEvent {
                key: rune::Key::Left,
                mods: rune::Mods {
                    cmd: true,
                    ..rune::Mods::default()
                },
            }
        } else {
            plain(rune::Key::Home)
        };
        press(&mut rt, end_key.clone());
        assert!(
            settle(&mut rt, |r| {
                let h = primary(r, id).head.get();
                h > 2 && h < wrapped_en.len()
            }),
            "visual LineEnd on wrapped line 0 must stop at visual wrap boundary (< {}), got {:?}",
            wrapped_en.len(),
            primary(&rt, id).head
        );
        let wrap_end_offset = primary(&rt, id).head.get();
        let affinity_state = rt.state.windows[MAIN_WINDOW_KEY]
            .caret_affinity
            .expect("soft-wrap LineEnd must record CaretAffinity::Upstream");
        assert_eq!(
            affinity_state.affinity,
            crate::state::CaretAffinity::Upstream
        );
        rt.frame(1.0 / 60.0);
        let caret_y_at_end = element_rect(&rt, crate::view::EDITOR_CARET)[1];
        assert!(
            (caret_y_at_end - line0_y).abs() <= 4.0,
            "Upstream soft-wrap LineEnd caret must stay visually on line 0 (line0_y={line0_y}, caret_y={caret_y_at_end})"
        );

        // Down from visual line 0's Upstream LineEnd must enter line 1 (not jump to line 2 or EOF).
        press(&mut rt, plain(rune::Key::Down));
        assert!(
            settle(&mut rt, |r| {
                let h = primary(r, id).head.get();
                h > wrap_end_offset && h < wrapped_en.len()
            }),
            "Down from soft-wrap line 0 End must land inside line 1 ({wrap_end_offset}..{}), got {:?}",
            wrapped_en.len(),
            primary(&rt, id).head
        );
        let line1_mid = primary(&rt, id).head.get();
        let line1_y = element_rect(&rt, crate::view::EDITOR_CARET)[1];
        assert!(
            line1_y > line0_y + 10.0,
            "caret must advance onto visual line 1"
        );

        // Home on line 1 lands at line 1's visual start (NOT byte 0!) with Downstream affinity.
        press(&mut rt, home_key);
        assert!(
            settle(&mut rt, |r| {
                let h = primary(r, id).head.get();
                h >= wrap_end_offset.saturating_sub(1) && h < line1_mid
            }),
            "visual LineStart on wrapped line 1 must land at line 1 start near {wrap_end_offset} (not 0), got {:?}",
            primary(&rt, id).head
        );
        assert!(
            rt.state.windows[MAIN_WINDOW_KEY].caret_affinity.is_none(),
            "LineStart must reset affinity to Downstream"
        );

        // 2. Variable-height wrapped CJK paragraph containing a tall inline fraction:
        //    stepping Down row-by-row reaches the end cleanly without stalling, and Up returns.
        let tall_math_src = "这是一段会自动换行的中文段落用于验证行高不均匀时的自适应探测，中间包含一个较高的行内分式 $\\frac{\\sum_{k=1}^{n} k^2}{n + 1}$ 以及后面的继续文字保证多行软换行稳定穿过每一条视觉行。";
        let (_tmp2, mut state2, id2) = workspace(tall_math_src);
        state2.set_projection(ProjectionPolicy::LiveWysiwyg);
        let (sheet, scale) = {
            let view = state2.view(Some(MAIN_WINDOW_KEY)).unwrap();
            (
                crate::settings_host::applied_stylesheet(&view, false),
                view.window.display_scale.max(1.0),
            )
        };
        let _ = crate::rich_islands::math::inline_math_image_sized_mode(
            &state2.app.islands.math,
            "\\frac{\\sum_{k=1}^{n} k^2}{n + 1}",
            false,
            sheet.inline_math_size(&pica_editor::LeafKind::Paragraph),
            sheet
                .block_for_leaf(&pica_editor::LeafKind::Paragraph)
                .color,
            scale,
            true,
        );
        let mut rt2 = runtime(state2);
        place(&mut rt2, id2, 0);
        let mut visited_offsets = vec![0usize];
        for _ in 0..8 {
            let prev = primary(&rt2, id2).head.get();
            press(&mut rt2, plain(rune::Key::Down));
            let moved = settle(&mut rt2, |r| primary(r, id2).head.get() > prev);
            let cur = primary(&rt2, id2).head.get();
            if !moved || cur == prev {
                break;
            }
            visited_offsets.push(cur);
            if cur == tall_math_src.len() {
                break;
            }
        }
        assert!(
            visited_offsets.len() >= 3 && *visited_offsets.last().unwrap() == tall_math_src.len(),
            "Down must traverse every visual line across tall inline math to EOF without stalling: {visited_offsets:?}"
        );
        // Stepping Up strictly decreases offsets all the way back to byte 0.
        let mut back_steps = 0usize;
        for _ in 0..10 {
            let prev = primary(&rt2, id2).head.get();
            if prev == 0 {
                break;
            }
            press(&mut rt2, plain(rune::Key::Up));
            assert!(
                settle(&mut rt2, |r| primary(r, id2).head.get() < prev),
                "Up across tall inline math must never stall at offset {prev}"
            );
            back_steps += 1;
        }
        assert_eq!(primary(&rt2, id2).head.get(), 0);
        assert!(
            back_steps >= 2,
            "expected multi-row upward traversal, got {back_steps}"
        );
    }

    #[test]
    fn issue_500_word_motion_skips_ten_thousand_ascii_spaces_in_milliseconds() {
        let spaces = " ".repeat(10_000);
        let ascii_src = format!("alpha{spaces}beta");
        let (doc, _) = session(&ascii_src);
        let rope = doc.text();
        let folds = raw_map(&doc);

        let started = std::time::Instant::now();
        let right = horizontal_target(rope, &folds, BufferOffset::new(5), Motion::WordRight)
            .expect("WordRight target");
        let left = horizontal_target(
            rope,
            &folds,
            BufferOffset::new(5 + 10_000),
            Motion::WordLeft,
        )
        .expect("WordLeft target");
        let elapsed = started.elapsed();

        assert_eq!(right.get(), ascii_src.len());
        assert_eq!(left.get(), 0);
        assert!(
            elapsed < std::time::Duration::from_millis(250),
            "WordRight/WordLeft over 10,000 ASCII spaces took {elapsed:?}"
        );

        // Verify UTF-8 multi-byte CJK boundaries remain exact across a long space run.
        let cjk_src = format!("中文{spaces}测试");
        let (cjk_doc, _) = session(&cjk_src);
        let cjk_rope = cjk_doc.text();
        let cjk_folds = raw_map(&cjk_doc);
        let mid = "中文".len();
        let cjk_right = horizontal_target(
            cjk_rope,
            &cjk_folds,
            BufferOffset::new(mid),
            Motion::WordRight,
        )
        .expect("CJK WordRight");
        assert!(
            cjk_right.get() > mid + 10_000,
            "WordRight across spaces must advance into following CJK word, got {}",
            cjk_right.get()
        );
        let cjk_left = horizontal_target(
            cjk_rope,
            &cjk_folds,
            BufferOffset::new(mid + 10_000),
            Motion::WordLeft,
        )
        .expect("CJK WordLeft");
        assert!(
            cjk_left.get() < mid,
            "WordLeft across spaces must step into preceding CJK word, got {}",
            cjk_left.get()
        );
    }
}
