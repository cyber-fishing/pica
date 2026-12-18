//! Rune-native pointer hit-testing for the document surface: click-to-caret
//! and drag selection over real text layout.
//!
//! Pointer input never guesses glyph widths. A press or drag is resolved
//! through Rune's own presented layout: [`rune::Tx::elements_at`] finds the leaf
//! under the point, [`rune::Tx::text_offset_at`] maps the point to a UTF-8 byte
//! offset in that leaf's presented text, and the same [`pica_editor::ViewportProjection`]
//! the renderer built maps it to a [`pica_buffer::BufferOffset`], ensuring pointer
//! input always follows presented layout rather than estimated widths.

mod gap_snap;
mod hit_dispatch;
mod resolve;

pub(crate) use self::gap_snap::axis_dist;
pub(crate) use self::hit_dispatch::{dispatch_drag_hit, drag, press};
pub(crate) use self::resolve::omitted_inline_spans_for_leaf;

#[cfg(test)]
#[path = "../pointer_tests.rs"]
mod tests;
