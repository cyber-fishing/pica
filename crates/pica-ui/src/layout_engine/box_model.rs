//! Resolved inline and block box-model metrics with mathematical anti-overlap guarantees.

use pica_settings::{BlockStyleOverride, InlineStyleOverride};
use rune::{Color, TextStyle};

use crate::theme::{WorkbenchTheme, mix_surface, resolve_color_spec};

/// Resolved inline styling for a single Markdown inline syntax construct.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ResolvedInlineStyle {
    /// Foreground color (when `Some`, overrides the enclosing leaf ink).
    pub color: Option<Color>,
    /// Optional translucent background pill tint.
    pub background: Option<Color>,
    /// Font size multiplier relative to the enclosing leaf's font size.
    pub font_scale: f32,
    /// Optional explicit font weight (`300.0..=800.0`).
    pub weight: Option<f32>,
    /// Whether this inline run is italicized.
    pub italic: bool,
    /// Whether this inline run draws an underline.
    pub underline: bool,
    /// Corner radius when `background` is present (clamped to avoid line bleed).
    pub radius: f32,
}

impl ResolvedInlineStyle {
    /// Computes the safe pixel font size for this inline span inside a host leaf.
    #[must_use]
    pub(crate) fn resolved_size(self, host_size: f32) -> f32 {
        (host_size * self.font_scale).clamp(10.0, 56.0)
    }

    /// Clamps pill corner radius so an inline background never bleeds into adjacent lines.
    #[must_use]
    pub(crate) fn safe_radius(self, host_line_px: f32) -> f32 {
        self.safe_radius_with_cap(host_line_px, 0.24, 6.0)
    }

    /// Clamps pill corner radius with explicit line-height ratio and pixel cap.
    #[must_use]
    pub(crate) fn safe_radius_with_cap(self, host_line_px: f32, ratio: f32, cap: f32) -> f32 {
        self.radius.clamp(0.0, (host_line_px * ratio).min(cap))
    }

    /// Applies color, weight, italic, font scale, underline, and background pill to `span`.
    #[must_use]
    pub(crate) fn apply_to_span(
        self,
        mut span: rune::Span,
        host_size: f32,
        underline_fallback: Option<Color>,
        bg_radius: f32,
    ) -> rune::Span {
        if let Some(color) = self.color {
            span = span.color(color);
        }
        if let Some(weight) = self.weight {
            span = span.weight(weight);
        }
        if (self.font_scale - 1.0).abs() > 0.005 {
            span = span.size(self.resolved_size(host_size));
        }
        if self.italic {
            span = span.italic();
        }
        if self.underline
            && let Some(ul) = self.color.or(underline_fallback)
        {
            span = span.underline(ul);
        }
        if let Some(bg) = self.background {
            span = span.bg(bg, bg_radius);
        }
        span
    }
}

/// Resolved box-model and typography metrics for a Markdown block construct.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ResolvedBlockBox {
    /// Fully resolved Rune text style (`size`, `weight`, `lh`, `tracking`, `italic`, `mono`).
    pub font: TextStyle,
    /// Foreground text color.
    pub color: Color,
    /// Optional block surface fill.
    pub background: Option<Color>,
    /// Accent / left-bar / bottom-rule color.
    pub accent_color: Color,
    /// Outer space above this block (`0.0` when first block in document).
    pub margin_top: f32,
    /// Outer space below this block (replaces uncoordinated double spacing).
    pub margin_bottom: f32,
    /// Horizontal inner padding inside the block frame.
    pub padding_x: f32,
    /// Vertical inner padding inside the block frame.
    pub padding_y: f32,
    /// Left border / accent bar thickness (`0.0` = none).
    pub border_left: f32,
    /// Bottom rule thickness (`0.0` = none).
    pub border_bottom: f32,
    /// Corner radius clamped to box geometry.
    pub radius: f32,
}

impl ResolvedBlockBox {
    /// Effective top margin respecting first-block-in-document collapse.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn effective_margin_top(self, is_first: bool) -> f32 {
        if is_first { 0.0 } else { self.margin_top }
    }

    /// Effective top padding after CSS-style vertical margin collapsing against
    /// the preceding sibling block's bottom margin:
    /// `prev_margin_bottom + collapsed_margin_top == max(prev_margin_bottom, self.margin_top)`.
    #[must_use]
    pub(crate) fn collapsed_margin_top(self, is_first: bool, prev_margin_bottom: f32) -> f32 {
        if is_first {
            0.0
        } else {
            (self.margin_top - prev_margin_bottom.max(0.0)).max(0.0)
        }
    }

    /// Computes the exact top offset inside a block row so an adornment of height
    /// `anchor_height` (such as a source line number, bookmark `◆`, or heading
    /// badge) aligns vertically to the first line's visual midline — strictly
    /// **inside** `collapsed_margin_top + self.padding_y`, never floating in the
    /// paragraph's top whitespace (#594 Phase 1).
    ///
    /// Derived purely from runtime `self.font.line_px()`, never platform constants.
    #[must_use]
    pub(crate) fn anchor_top_offset(self, anchor_height: f32, collapsed_margin_top: f32) -> f32 {
        let mt = collapsed_margin_top.max(0.0);
        let first_line_h = self.font.line_px().max(anchor_height.max(0.0));
        let in_line = ((first_line_h - anchor_height.max(0.0)) * 0.5).max(0.0);
        mt + self.padding_y + in_line
    }

    /// Minimum outer height of a single-line instance of this block (used by
    /// layout invariant tests).
    #[cfg(test)]
    #[must_use]
    pub(crate) fn single_line_outer_height(self, is_first: bool) -> f32 {
        self.effective_margin_top(is_first)
            + self.padding_y * 2.0
            + self.font.line_px()
            + self.border_bottom
            + self.margin_bottom
    }
}

pub(super) struct InlineDefaults {
    pub color: Option<Color>,
    pub background: Option<Color>,
    pub font_scale: f32,
    pub weight: Option<f32>,
    pub italic: bool,
    pub underline: bool,
    pub radius: f32,
}

pub(super) fn resolve_inline(
    ov: &InlineStyleOverride,
    theme: WorkbenchTheme,
    defaults: InlineDefaults,
) -> ResolvedInlineStyle {
    let color = ov
        .color
        .as_deref()
        .and_then(|s| resolve_color_spec(s, theme))
        .or(defaults.color);
    let background = ov
        .background
        .as_deref()
        .and_then(|s| resolve_color_spec(s, theme))
        .map(|c| mix_surface(theme.paper, c, if theme.dark { 0.10 } else { 0.12 }))
        .or(defaults.background);
    let font_scale = ov
        .font_scale
        .unwrap_or(defaults.font_scale)
        .clamp(0.75, 1.25);
    let weight = ov
        .weight
        .map(|w| f32::from(w.clamp(300, 800)))
        .or(defaults.weight);
    let italic = ov.italic.unwrap_or(defaults.italic);
    let underline = ov.underline.unwrap_or(defaults.underline);
    let radius = ov.radius.unwrap_or(defaults.radius).clamp(0.0, 8.0);
    ResolvedInlineStyle {
        color,
        background,
        font_scale,
        weight,
        italic,
        underline,
        radius,
    }
}

pub(super) struct BlockDefaults {
    pub color: Color,
    pub background: Option<Color>,
    pub accent_color: Color,
    pub font_scale: f32,
    pub line_height: f32,
    pub weight: f32,
    pub italic: bool,
    pub mono: bool,
    pub tracking_scale: f32,
    pub margin_top: f32,
    pub margin_bottom: f32,
    pub padding_x: f32,
    pub padding_y: f32,
    pub border_left: f32,
    pub border_bottom: f32,
    pub radius: f32,
}

pub(super) fn resolve_block(
    ov: &BlockStyleOverride,
    theme: WorkbenchTheme,
    base_size: f32,
    tracking: f32,
    max_inline_scale: f32,
    has_prose_pill: bool,
    defaults: BlockDefaults,
) -> ResolvedBlockBox {
    let color = ov
        .color
        .as_deref()
        .and_then(|s| resolve_color_spec(s, theme))
        .unwrap_or(defaults.color);
    let background = ov
        .background
        .as_deref()
        .and_then(|s| resolve_color_spec(s, theme))
        .map(|c| mix_surface(theme.paper, c, if theme.dark { 0.08 } else { 0.10 }))
        .or(defaults.background);
    let accent_color = ov
        .accent_color
        .as_deref()
        .and_then(|s| resolve_color_spec(s, theme))
        .unwrap_or_else(|| {
            if ov.border_left.unwrap_or(0.0) > 0.0 && defaults.border_left == 0.0 {
                if ov.color.is_some() {
                    color.alpha(0.75)
                } else {
                    theme.accent.alpha(0.75)
                }
            } else {
                defaults.accent_color
            }
        });

    let font_scale = ov
        .font_scale
        .unwrap_or(defaults.font_scale)
        .clamp(0.75, 2.50);
    let font_size = ((base_size * font_scale) * 2.0).round() * 0.5;
    let font_size = font_size.clamp(10.0, 56.0);
    let req_lh_ratio = ov
        .line_height
        .unwrap_or(defaults.line_height)
        .clamp(1.15, 2.20);

    // Guarantee vertical headroom for largest inline spans & inline background pills.
    let min_ratio = (max_inline_scale * 1.24).max(1.22);
    let min_leading = if has_prose_pill { 6.0 } else { 4.0 };
    let line_height = (font_size * req_lh_ratio)
        .max(font_size * min_ratio)
        .max(font_size + min_leading)
        .round();

    let weight = ov
        .weight
        .map_or(defaults.weight, |w| f32::from(w.clamp(300, 800)));
    let italic = ov.italic.unwrap_or(defaults.italic);

    let mut font = TextStyle::new(font_size, weight)
        .lh(line_height)
        .tracking(tracking * defaults.tracking_scale);
    if italic {
        font = font.italic();
    }
    if defaults.mono {
        font = font.mono();
    }

    let margin_top = ov
        .margin_top
        .unwrap_or(defaults.margin_top)
        .clamp(0.0, 48.0);
    let margin_bottom = ov
        .margin_bottom
        .unwrap_or(defaults.margin_bottom)
        .clamp(0.0, 48.0);
    let border_left = ov
        .border_left
        .unwrap_or(defaults.border_left)
        .clamp(0.0, 6.0);
    let border_bottom = ov
        .border_bottom
        .unwrap_or(defaults.border_bottom)
        .clamp(0.0, 3.0);

    // Geometry safety: ensure text never collides with left accent bars or card edges.
    let mut padding_x = ov.padding_x.unwrap_or(defaults.padding_x).clamp(0.0, 36.0);
    let mut padding_y = ov.padding_y.unwrap_or(defaults.padding_y).clamp(0.0, 28.0);
    if border_left > 0.0 {
        padding_x = padding_x.max(border_left + 8.0);
    }
    if background.is_some() {
        padding_x = padding_x.max(10.0);
        padding_y = padding_y.max(6.0);
    }
    let max_safe_radius = (padding_y * 2.0 + line_height * 0.5).min(16.0);
    let radius = ov
        .radius
        .unwrap_or(defaults.radius)
        .clamp(0.0, max_safe_radius);

    ResolvedBlockBox {
        font,
        color,
        background,
        accent_color,
        margin_top,
        margin_bottom,
        padding_x,
        padding_y,
        border_left,
        border_bottom,
        radius,
    }
}
