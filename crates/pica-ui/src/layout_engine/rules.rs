//! Centralized line, divider, rail, and border rules owned by [`super::DocumentStyleSheet`]
//! (#594 Phase 1). Eliminates scattered stroke widths and opacities in view code.

use rune::Color;

use crate::theme::WorkbenchTheme;

use super::box_model::ResolvedBlockBox;

/// Unified non-interactive stroke/border/rail decoration tokens solved once per theme.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ResolvedLineRules {
    /// Horizontal thematic break (`---`) stroke thickness in logical points.
    pub thematic_break_thickness: f32,
    /// Horizontal thematic break (`---`) stroke color.
    pub thematic_break_color: Color,
    /// Subtle bottom rule beneath a collapsed heading section.
    pub heading_fold_rule_thickness: f32,
    /// Color of the collapsed heading section underline.
    pub heading_fold_rule_color: Color,
    /// Vertical guide rail for expanded `<details>` disclosure blocks.
    pub details_rail_thickness: f32,
    /// Left indentation inside an expanded `<details>` block.
    pub details_indent: f32,
    /// Color of the `<details>` vertical guide rail.
    pub details_rail_color: Color,
    /// Quiet source line number ink in `SubtleAlways` mode at rest.
    pub rail_line_ink_subtle: Color,
    /// Active / hovered source line number ink in the left margin rail.
    pub rail_line_ink_active: Color,
    /// Quiet bookmark `◆` anchor ink in the left margin rail.
    pub rail_bookmark_ink: Color,
}

impl ResolvedLineRules {
    /// Solves every non-interactive line and margin-rail color/thickness from `theme`
    /// and the document's resolved `thematic_break` box.
    #[must_use]
    pub(crate) fn resolve(theme: WorkbenchTheme, thematic_break: ResolvedBlockBox) -> Self {
        Self {
            thematic_break_thickness: thematic_break.border_bottom.max(1.0),
            thematic_break_color: thematic_break.accent_color,
            heading_fold_rule_thickness: 1.0,
            heading_fold_rule_color: theme.rule.alpha(0.35),
            details_rail_thickness: 2.0,
            details_indent: 14.0,
            details_rail_color: theme.rule.alpha(0.60),
            rail_line_ink_subtle: theme.muted.alpha(if theme.dark { 0.44 } else { 0.46 }),
            rail_line_ink_active: theme.ink.alpha(0.78),
            rail_bookmark_ink: theme.accent,
        }
    }
}
