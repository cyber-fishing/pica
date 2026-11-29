//! Shared measurement for the atomic frontmatter surface and its GPUI island.

use pica_editor::FrontmatterSummary;

use crate::theme::Theme;

/// Header plus publication explanation, before ordinary metadata rows.
const FIXED_ROWS: f32 = 2.0;

/// Height of one metadata row in logical pixels.
pub(crate) fn row_height(theme: &Theme) -> f32 {
    (theme.base_font_size * theme.line_height_ratio).max(24.0)
}

/// Height reserved in the canvas for exactly the rows the island will paint.
pub(crate) fn card_height(theme: &Theme, summary: &FrontmatterSummary) -> f32 {
    let ordinary = summary.fields.len() + usize::from(summary.omitted > 0);
    (FIXED_ROWS + ordinary as f32) * row_height(theme) + 2.0 * theme.surface_padding
}
