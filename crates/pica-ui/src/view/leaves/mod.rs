//! Inline leaf projection, math/footnote widgets, caret slot, and line-number gutters.

pub(in crate::view) mod code_actions;
mod display;
mod element;
mod heading;
mod range_cursor;
mod styling;

pub(in crate::view) use self::display::{collect_math_block_numbers, leaf_display};
pub(in crate::view) use self::element::{build_line_numbers_column, leaf_element};
pub(in crate::view) use self::heading::HeadingFoldSlot;
pub(in crate::view) use self::styling::run_span;
pub(crate) use self::styling::{
    CaretDisplay, caret_slot, editor_ime_corner_badge, leaf_font, styled_run_span,
};
#[cfg(test)]
pub(in crate::view) use crate::rich_islands::math::extract_latex_tag;
