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

mod logical;
mod visual_land;
mod visual_probe;
mod visual_step;
mod visual_types;

/// The farthest bytes copied while probing for word characters.
pub(super) const WORD_PROBE_LIMIT: usize = 4 * 1024;

/// Maximum consecutive virtual scroll/skip hops per visual Up/Down move
/// (mirrors Rune's `caret_browse::pending::MAX_SEEK_HOPS = 8`), handling
/// estimated-vs-measured height adjustments and consecutive non-text blocks
/// without risking infinite loops.
pub(super) const MAX_SEEK_HOPS: u8 = 8;

#[allow(unused_imports)]
pub(crate) use self::logical::caret_step_visible;
#[allow(unused_imports)]
pub use self::logical::{
    Motion, VerticalGoal, graphemes_from, horizontal_target, moved_selection, projection,
    snap_to_grapheme, snap_to_grapheme_ceil, snap_to_nearest_grapheme, vertical_steps_target,
    vertical_target,
};
pub(crate) use self::visual_land::{active_caret_vrow_key, offscreen_caret_vrow_key};
#[allow(unused_imports)]
pub(crate) use self::visual_probe::visual_line_edge_motion;
#[allow(unused_imports)]
pub(crate) use self::visual_step::visual_key_motion;
#[allow(unused_imports)]
pub(crate) use self::visual_types::{
    QueuedVisualStep, VerticalGoalState, VisualGoal, VisualMotionQueue,
};

#[cfg(test)]
#[allow(unused_imports)]
use {
    self::logical::*,
    self::visual_land::*,
    self::visual_probe::*,
    self::visual_step::*,
    self::visual_types::*,
    crate::state::{WindowHost, WindowView, WindowViewMut, WorkbenchRead},
    pica_buffer::{Bias, BufferOffset, Revision, Rope, Selection, SelectionSet, TextSource},
    pica_editor::{
        Direction, DocumentSession, FoldSource, PaneId, PaneState, ProjectionPolicy,
        ViewportProjection, caret_step,
    },
    pica_workspace::DocumentId,
    rune::Tx,
    std::ops::Range,
};

#[cfg(test)]
#[path = "../editor_motion_tests.rs"]
mod tests;
