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
use std::ops::Range;
use std::rc::Rc;

use pica_buffer::{Bias, BufferOffset, Revision, Rope, Selection, SelectionSet, TextSource};
use pica_editor::{
    Direction, DisplayMap, DisplayOffset, DocumentSession, FoldSource, PaneState, caret_step,
};
use pica_workspace::DocumentId;
use rune::Tx;

use crate::state::{WindowHost, WindowViewMut};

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
pub fn projection(document: &DocumentSession, pane: &PaneState) -> DisplayMap {
    let reveal = crate::document::effective_reveal_ranges(pane, pane.projection(), None);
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
        Motion::PageUp(lines) => {
            let target = vertical_steps_target(text, selection.head, true, lines, goal)
                .unwrap_or(selection.head);
            snap_to_grapheme(text, target)
        }
        Motion::PageDown(lines) => {
            let target = vertical_steps_target(text, selection.head, false, lines, goal)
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

// ── Visual-row vertical motion ──────────────────────────────────────────────
//
// Up/Down aim at the wrap layout Rune actually paints. The renderer resolves
// the caret into one leaf's inline box (`crate::view::EDITOR_CARET`), so its
// window rect is the caret's measured position; probing the target row's byte
// at the remembered column (`Tx::text_offset_at`) gives a real-layout landing
// point without guessing glyph widths. Both reads are pick reads against the
// last presented frame, so a move lands within two frames of the key press.

/// A leaf's presentation identity for visual motion: its element key, the
/// display range the renderer gave it, and its visible content length. The
/// display range can extend past the content when trailing source (a line
/// ending) maps into the leaf without visible bytes; probes index the content.
#[derive(Clone)]
struct VisualLeaf {
    /// The `leaf-{start}-{end}-{index}` key the view painted it with.
    key: String,
    /// Display offset of the leaf's first visible byte.
    display_start: usize,
    /// Display offset just past the leaf's mapped source end.
    display_end: usize,
    /// Visible content bytes; probes and landings clamp to this.
    len: usize,
    /// Line box height in points from the leaf's active `TextStyle::line_px()`.
    line_px: f32,
    /// Whether the leaf's source range ends at the document end.
    last: bool,
}

/// What the key handler learns synchronously, before any pick read.
#[derive(Clone)]
struct VisualPrep {
    /// The active document the move applies to.
    id: DocumentId,
    /// The revision the leaf geometry was computed at; landings re-check it.
    revision: Revision,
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
    /// The remembered column when it still belongs to this caret.
    goal: Option<f32>,
    /// The leaf that presents the caret.
    leaf: VisualLeaf,
    /// The leaf visually above, when any.
    previous: Option<VisualLeaf>,
    /// The leaf visually below, when any.
    next: Option<VisualLeaf>,
}

/// How the synchronous preparation decided to serve the key.
enum VisualOutcome {
    /// No active document: the key is not ours to claim.
    NoDocument,
    /// Claim the key without moving (an IME composition was cancelled, or the
    /// document presents no leaf at all).
    Claim,
    /// Measured layout cannot serve this move (multiple carets or a caret past
    /// the last painted leaf): logical rows take over.
    Legacy,
    /// Ready to queue the layout reads. Boxed so the outcome variants stay
    /// small while the prep carries the neighbour leaves.
    Prepared(Box<VisualPrep>),
}

/// One probe step: queue this point, or skip the probe for an already-known
/// target.
enum Probe {
    /// Queue `text_offset_at` at this point in this leaf's text.
    At {
        /// The leaf to probe.
        leaf: VisualLeaf,
        /// Window-x of the goal column.
        x: f32,
        /// Window-y of the target row's middle.
        y: f32,
        /// Whether this probe crosses into a neighbour leaf; a miss there
        /// stays, a miss in the caret's own leaf falls back to logical rows.
        cross: bool,
    },
    /// No probe needed: the target is already known.
    Resolved(VisualTarget),
}

/// The probe-resolved target of one visual step.
enum VisualTarget {
    /// Land at this content byte inside this leaf.
    Byte(VisualLeaf, usize),
    /// No visual row lies in this direction: the move goes to the document
    /// start (Up) or end (Down), like the logical fallback and platform
    /// text fields.
    Edge,
    /// The reads needed to aim failed: the caret stays, the key stays claimed.
    Stay,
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
    let Some(outcome) = state.route(&key, |window| prepare_visual(window, up, extend)) else {
        return false;
    };
    match outcome {
        VisualOutcome::NoDocument => false,
        VisualOutcome::Claim => true,
        VisualOutcome::Legacy => {
            legacy_visual::<S>(state, up, extend, tx);
            true
        }
        VisualOutcome::Prepared(prep) => {
            queue_geometry::<S>(tx, *prep);
            true
        }
    }
}

/// The synchronous half: snapshot the caret's leaf geometry exactly as the
/// renderer computed it, so the probe reads aim at the right element.
fn prepare_visual(window: &mut WindowViewMut<'_>, up: bool, extend: bool) -> VisualOutcome {
    let Some(id) = window.active_document() else {
        return VisualOutcome::NoDocument;
    };
    if window
        .document_and_pane(id)
        .is_some_and(|(_, pane)| pane.marked_range().is_some())
    {
        // IME composition owns the caret; cancel like every cursor command.
        window.ime_cancel();
        return VisualOutcome::Claim;
    }
    let Some((document, pane)) = window.document_and_pane(id) else {
        return VisualOutcome::NoDocument;
    };
    let selections = pane.selections().clone();
    if selections.selections().len() > 1 {
        // One measured column per caret is not meaningful; logical rows are.
        return VisualOutcome::Legacy;
    }
    let primary = selections.primary();
    let revision = document.revision();
    let text_end = document.text().end();
    let map = projection(document, pane);
    let caret = map.to_display(primary.head, Bias::Right).get();
    let goal = window
        .window
        .visual_goal
        .filter(|(_, head)| *head == primary.head)
        .map(|(x, _)| x);
    let trailing_empty_line =
        crate::document::has_trailing_empty_line(document.text(), pane.projection());
    let snapshot = crate::document::snapshot(document, pane, pane.projection());
    let is_live = pane.projection().is_rendered();
    let theme = crate::settings_host::applied_theme(&*window, false);
    let sheet = crate::settings_host::applied_stylesheet(&*window, false);
    let mut leaves: Vec<VisualLeaf> = Vec::new();
    for block in &snapshot.blocks {
        for leaf in &block.leaves {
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
            leaves.push(VisualLeaf {
                key: crate::document::indexed_leaf_key(block.index, leaf.index),
                display_start: map.to_display(leaf.range.start, Bias::Right).get(),
                display_end: map.to_display(leaf.range.end, Bias::Right).get(),
                len: leaf.runs.iter().map(|run| run.text.len()).sum(),
                line_px,
                last: leaf.range.end == text_end && !trailing_empty_line,
            });
        }
    }
    if trailing_empty_line || leaves.is_empty() {
        let end_display = map.to_display(text_end, Bias::Right).get();
        let trailing_line_px = if !is_live {
            theme.source.line_px()
        } else {
            sheet.paragraph.font.line_px()
        };
        leaves.push(VisualLeaf {
            key: crate::view::TRAILING_CARET_KEY.to_owned(),
            display_start: end_display,
            display_end: end_display,
            len: 0,
            line_px: trailing_line_px,
            last: true,
        });
    }
    // Resolve the caret's leaf with the renderer's own rule (`semantic_document`
    // in view.rs): a boundary goes to the following leaf; only the final
    // document boundary belongs to the previous one. A caret past the final
    // leaf's end sits in the trailing-caret element, where logical rows are
    // the sound fallback.
    let mut caret_leaf = None;
    for (index, leaf) in leaves.iter().enumerate() {
        if caret >= leaf.display_start
            && (caret < leaf.display_end || leaf.last && caret == leaf.display_end)
        {
            caret_leaf = Some(index);
            break;
        }
    }
    let Some(index) = caret_leaf else {
        return VisualOutcome::Legacy;
    };
    VisualOutcome::Prepared(Box::new(VisualPrep {
        id,
        revision,
        up,
        extend,
        anchor: primary.anchor,
        head: primary.head,
        goal,
        leaf: leaves[index].clone(),
        previous: index.checked_sub(1).map(|before| leaves[before].clone()),
        next: leaves.get(index + 1).cloned(),
    }))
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

/// Turns the rects into the one target probe and queues it, or falls back to
/// logical rows when the caret or its leaf failed to measure.
fn resolve_geometry<S: WindowHost>(
    state: &mut S,
    prep: &VisualPrep,
    geometry: &Geometry,
    tx: &mut Tx,
) {
    let (Some(caret), Some(leaf)) = (geometry.caret, geometry.leaf) else {
        legacy_visual(state, prep.up, prep.extend, tx);
        return;
    };
    let line_px = prep.leaf.line_px.max(caret[3]);
    if line_px <= 0.0 || leaf[3] <= 0.0 {
        legacy_visual(state, prep.up, prep.extend, tx);
        return;
    }
    let rows = ((leaf[3] / line_px).round() as usize).max(1);
    // Rows sit on a uniform line grid of height `line_px`, while `caret[3]` is
    // the visual bar height (`~1.2 * font_size`), so locate the caret row from
    // the caret's vertical midpoint.
    let row = ((caret[1] + caret[3] / 2.0 - leaf[1]) / line_px)
        .floor()
        .clamp(0.0, rows.saturating_sub(1) as f32) as usize;
    let goal_x = prep.goal.unwrap_or(caret[0] + 1.0);
    let probe = if prep.up {
        if row > 0 {
            probe_row(prep.leaf.clone(), leaf, line_px, goal_x, row - 1)
        } else {
            cross_probe(prep.previous.clone(), geometry.previous, goal_x, true)
        }
    } else if row + 1 < rows {
        probe_row(prep.leaf.clone(), leaf, line_px, goal_x, row + 1)
    } else {
        cross_probe(prep.next.clone(), geometry.next, goal_x, false)
    };
    match probe {
        Probe::At {
            leaf: target,
            x,
            y,
            cross,
        } => {
            let prep = prep.clone();
            tx.text_offset_at(target.key.clone(), x, y, move |state: &mut S, byte, tx| {
                let Some(byte) = byte else {
                    if cross {
                        land(state, &prep, VisualTarget::Stay, goal_x, tx);
                    } else {
                        legacy_visual(state, prep.up, prep.extend, tx);
                    }
                    return;
                };
                land(state, &prep, VisualTarget::Byte(target, byte), goal_x, tx);
            });
        }
        Probe::Resolved(target) => land(state, prep, target, goal_x, tx),
    }
}

/// The probe point of the visual row `row` inside a leaf of rect `rect`.
fn probe_row(leaf: VisualLeaf, rect: [f32; 4], line_px: f32, goal_x: f32, row: usize) -> Probe {
    Probe::At {
        leaf,
        x: goal_x,
        y: rect[1] + (row as f32 + 0.5) * line_px,
        cross: false,
    }
}

/// The probe one step across the leaf boundary: the previous leaf's last row
/// or the next leaf's first row at the goal column. An empty neighbour takes
/// its only byte; a neighbour without a presented rect stays; no neighbour at
/// all means the document edge.
fn cross_probe(
    neighbour: Option<VisualLeaf>,
    rect: Option<[f32; 4]>,
    goal_x: f32,
    up: bool,
) -> Probe {
    let Some(neighbour) = neighbour else {
        return Probe::Resolved(VisualTarget::Edge);
    };
    if neighbour.len == 0 {
        return Probe::Resolved(VisualTarget::Byte(neighbour, 0));
    }
    let Some(rect) = rect else {
        return Probe::Resolved(VisualTarget::Stay);
    };
    Probe::At {
        leaf: neighbour,
        x: goal_x,
        y: if up {
            rect[1] + rect[3] - 1.0
        } else {
            rect[1] + 1.0
        },
        cross: true,
    }
}

/// Installs the probed landing: the display offset maps back through the
/// renderer's display map at the key's revision, the selection is replaced
/// primary-only, and the goal column is remembered for the next step.
fn land<S: WindowHost>(
    state: &mut S,
    prep: &VisualPrep,
    target: VisualTarget,
    goal_x: f32,
    tx: &mut Tx,
) {
    let key = S::event_key(tx).to_owned();
    let mut landed = false;
    state.route(&key, |window| {
        let head = {
            let Some((document, pane)) = window.document_and_pane(prep.id) else {
                return;
            };
            if document.revision() != prep.revision {
                // The text moved between the key press and this read: drop the
                // move rather than land on a shifted offset.
                return;
            }
            match &target {
                VisualTarget::Byte(leaf, byte) => {
                    let map = projection(document, pane);
                    let display =
                        (leaf.display_start + (*byte).min(leaf.len)).min(leaf.display_end);
                    map.to_buffer(DisplayOffset::new(display), Bias::Right)
                }
                VisualTarget::Edge => {
                    if prep.up {
                        BufferOffset::ZERO
                    } else {
                        document.text().end()
                    }
                }
                VisualTarget::Stay => return,
            }
        };
        let Some(selections) = window
            .document_and_pane(prep.id)
            .map(|(_, pane)| pane.selections().clone())
        else {
            return;
        };
        // A newer key press or pointer hit moved the selection while this
        // read was in flight; the stale move must not clobber it.
        let stale = selections.primary().head != prep.head
            || prep.extend && selections.primary().anchor != prep.anchor;
        if stale {
            return;
        }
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
        if window.replace_selections(prep.id, SelectionSet::new(primary, others)) {
            landed = true;
        }
        // The column outlives the move so the next step probes the same x.
        window.window.visual_goal = Some((goal_x, head));
    });
    if landed {
        tx.scroll_into_view(crate::view::EDITOR_CARET);
    }
}

/// Serves the key through the logical-row fallback and reveals the caret.
fn legacy_visual<S: WindowHost>(state: &mut S, up: bool, extend: bool, tx: &mut Tx) {
    let key = S::event_key(tx).to_owned();
    state.route(&key, |window| {
        window.apply_key_motion(if up { Motion::Up } else { Motion::Down }, extend);
    });
    tx.scroll_into_view(crate::view::EDITOR_CARET);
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
        let vertical = matches!(
            motion,
            Motion::Up | Motion::Down | Motion::PageUp(_) | Motion::PageDown(_)
        );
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
            let new_head = self.vertical_goal_at_caret().map(|caret| caret.head);
            match (goal, new_head) {
                (Some(previous), Some(head)) => Some(VerticalGoal {
                    graphemes: previous.graphemes,
                    head,
                }),
                (None, Some(_)) => self.vertical_goal_at_caret(),
                _ => None,
            }
        } else {
            None
        };
        moved
    }

    /// Forgets the remembered vertical goal, so the next Up/Down starts from
    /// the caret's own column. Call after any edit or horizontal move.
    pub fn clear_vertical_goal(&mut self) {
        self.window.vertical_goal = None;
        self.window.visual_goal = None;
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
        let vertical = matches!(
            motion,
            Motion::Up | Motion::Down | Motion::PageUp(_) | Motion::PageDown(_)
        );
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
        let Some(pane_id) = self.window.active_pane_id(id) else {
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
        if changed {
            self.sync_table_menu(id);
        }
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
}
