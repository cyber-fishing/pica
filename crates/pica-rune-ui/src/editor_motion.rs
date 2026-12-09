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
//! Up/Down move over logical rows ([`Rope::line_range`], which excludes a
//! `\r\n` or `\n` terminator) and remember the caret's *grapheme column*
//! ([`VerticalGoal`]), never a byte or monospace column. A row shorter than
//! the goal clamps to the row end; moving past the first or last row goes to
//! the document start or end.
//!
//! True visual-row motion needs measured text layout. The pinned Rune revision
//! exposes `Runtime::text_line` and `Runtime::text_offset_at` only for
//! `TextEdit`-backed text fields, which ADR 0012 forbids as document text, and
//! the semantic `text` elements this host paints expose no per-line geometry to
//! key handlers. Logical rows are therefore the sound fallback for this slice;
//! a layout-aware host can supply visual rows later without changing this
//! module's API. Paging stays with Rune's scroll view: `PageUp`/`PageDown`
//! scroll without moving the caret, as they do in a platform text field.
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

use std::ops::Range;

use pica_buffer::{Bias, BufferOffset, Rope, Selection, SelectionSet, TextSource};
use pica_editor::{Direction, DisplayMap, DocumentSession, FoldSource, PaneState, caret_step};
use pica_workspace::DocumentId;

use crate::state::WindowViewMut;

/// The farthest bytes copied while probing for word characters.
const WORD_PROBE_LIMIT: usize = 4 * 1024;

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
pub fn projection(document: &DocumentSession, pane: &PaneState) -> DisplayMap {
    let reveal: Vec<_> = pane
        .selections()
        .iter()
        .map(Selection::range)
        .chain(pane.marked_range())
        .collect();
    DisplayMap::build(
        document.text(),
        document.syntax(),
        pane.projection(),
        &reveal,
        None,
    )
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
        Motion::Left => caret_step(text, map, head, Direction::Left),
        Motion::Right => caret_step(text, map, head, Direction::Right),
        Motion::WordRight => {
            let mut at = head;
            loop {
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
                out_of_fold(map, row.start, Direction::Right)
            } else {
                out_of_fold(map, row.end, Direction::Left)
            }
        }
        Motion::DocStart => BufferOffset::ZERO,
        Motion::DocEnd => text.end(),
        Motion::Up | Motion::Down => return None,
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

/// Whether `from..to` contains an alphanumeric character. Bounded so a long
/// run of symbols costs a fixed slice.
fn word_chars_between(text: &Rope, from: BufferOffset, to: BufferOffset) -> bool {
    let (start, end) = (from.min(to), from.max(to));
    let end = end.min(start + WORD_PROBE_LIMIT);
    text.slice(start..end).chars().any(char::is_alphanumeric)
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
    let point = text.offset_to_point(from);
    text.line_range(point.row)?;
    let target_row = if up {
        point.row.checked_sub(1)
    } else {
        Some(point.row.saturating_add(1))
    };
    match target_row.and_then(|row| text.line_range(row)) {
        Some(target) => Some(goal.offset_in(text, target.start, target.end)),
        None => Some(if up { BufferOffset::ZERO } else { text.end() }),
    }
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
            snap_to_grapheme(text, target)
        }
        motion => horizontal_target(text, map, selection.head, motion).unwrap_or(selection.head),
    };
    if extend {
        Selection::new(selection.anchor, head)
    } else {
        Selection::caret(head)
    }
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
    /// Moves every caret of the active pane by `motion` and remembers the
    /// vertical goal between consecutive Up/Down presses.
    ///
    /// This is the key-binding entry point. Up/Down reuse the window's stored
    /// [`VerticalGoal`] while it still belongs to the primary caret (so a
    /// short row in between does not shrink the column) and capture a fresh
    /// one otherwise; after the move the stored goal describes the new caret.
    /// Every other motion forgets the goal. Returns `false` without an active
    /// document or when nothing moved.
    pub fn apply_key_motion(&mut self, motion: Motion, extend: bool) -> bool {
        let vertical = matches!(motion, Motion::Up | Motion::Down);
        let caret = self.vertical_goal_at_caret();
        let goal = if vertical {
            self.window
                .vertical_goal
                .filter(|goal| Some(goal.head) == caret.map(|goal| goal.head))
                .or(caret)
        } else {
            None
        };
        let moved = self.apply_motion_with_goal(motion, extend, goal);
        self.window.vertical_goal = if vertical {
            self.vertical_goal_at_caret()
        } else {
            None
        };
        moved
    }

    /// Forgets the remembered vertical goal, so the next Up/Down starts from
    /// the caret's own column. Call after any edit or horizontal move.
    pub fn clear_vertical_goal(&mut self) {
        self.window.vertical_goal = None;
    }

    /// The goal the primary caret occupies now, or `None` without a pane.
    fn vertical_goal_at_caret(&self) -> Option<VerticalGoal> {
        let (document, pane) = self.document_and_pane(self.active_document()?)?;
        Some(VerticalGoal::at(
            document.text(),
            pane.selections().primary().head,
        ))
    }

    /// Moves every caret of the active pane by `motion`; with `extend` the
    /// anchors stay fixed. Returns `false` without an active document or when
    /// nothing moved.
    ///
    /// Any IME composition is cancelled first, matching the pane's other
    /// cursor and editing commands.
    ///
    /// The vertical goal is rebuilt from the primary caret on each call; see
    /// [`Self::apply_motion_with_goal`] for a host-held goal.
    // Retained for pointer and command wiring; unused until a chord or pointer
    // source claims it (see the module doc).
    #[allow(dead_code)]
    pub fn apply_motion(&mut self, motion: Motion, extend: bool) -> bool {
        self.apply_motion_with_goal(motion, extend, None)
    }

    /// [`Self::apply_motion`] with a host-held vertical goal.
    ///
    /// The goal is only consulted by Up/Down. Pass `None` to capture it from
    /// the current caret, which is what a host without goal storage does.
    pub fn apply_motion_with_goal(
        &mut self,
        motion: Motion,
        extend: bool,
        goal: Option<VerticalGoal>,
    ) -> bool {
        self.ime_cancel();
        let Some(id) = self.active_document() else {
            return false;
        };
        let Some((document, pane)) = self.document_and_pane(id) else {
            return false;
        };
        let text = document.text();
        let selections = pane.selections().clone();
        let vertical = matches!(motion, Motion::Up | Motion::Down);
        let goal = match (vertical, goal) {
            (true, Some(goal)) => goal,
            _ => VerticalGoal::at(text, selections.primary().head),
        };
        let map = projection(document, pane);
        let moved: Vec<_> = selections
            .iter()
            .map(|selection| moved_selection(text, &map, *selection, motion, extend, goal))
            .collect();
        let primary = moved[selections.primary_index()];
        let others = moved
            .into_iter()
            .enumerate()
            .filter_map(|(index, selection)| {
                (index != selections.primary_index()).then_some(selection)
            });
        let moved = SelectionSet::new(primary, others);
        if moved == selections {
            return false;
        }
        self.replace_selections(id, moved)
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

    /// Installs `selections` in the active pane and reports a real change.
    fn replace_selections(&mut self, id: DocumentId, selections: SelectionSet) -> bool {
        let Some(pane_id) = self.window.pane.pane(id) else {
            return false;
        };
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
        changed
    }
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

    fn raw_map(document: &DocumentSession) -> DisplayMap {
        DisplayMap::build(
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

    fn horizontal(text: &Rope, map: &DisplayMap, head: usize, motion: Motion) -> usize {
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
        let map = DisplayMap::build(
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
}
