//! Resolved layout-safe styles for Layer 2 custom inline and block syntax rules.

use pica_markdown::{BorderLineStyle, CustomBlockRule, CustomInlineRule};
use rune::{Color, TextStyle};

use crate::theme::{WorkbenchTheme, mix_surface, resolve_color_spec};

use super::box_model::{ResolvedBlockBox, ResolvedInlineStyle};

/// Resolved layout-safe styling for one user-defined custom inline syntax rule.
#[derive(Clone, Debug)]
pub(crate) struct ResolvedCustomInlineStyle {
    /// Shared inline color, pill background, radius, font scale, weight, and italic metrics.
    pub inline: ResolvedInlineStyle,
    /// Optional short icon/badge prefix rendered before inner text.
    pub icon_prefix: Option<String>,
}

impl ResolvedCustomInlineStyle {
    /// Resolves a [`CustomInlineRule`] against `theme` with anti-overlap bounds.
    #[must_use]
    pub(crate) fn resolve(rule: &CustomInlineRule, theme: WorkbenchTheme) -> Self {
        let color = rule
            .color
            .as_deref()
            .and_then(|s| resolve_color_spec(s, theme));
        let background = rule
            .background
            .as_deref()
            .and_then(|s| resolve_color_spec(s, theme))
            .map(|c| mix_surface(theme.paper, c, if theme.dark { 0.14 } else { 0.16 }));
        let radius = rule.border_radius.unwrap_or(4.0).clamp(0.0, 12.0);
        let font_scale = rule.font_scale.unwrap_or(1.0).clamp(0.75, 1.35);
        let icon_prefix = rule
            .icon_prefix
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        Self {
            inline: ResolvedInlineStyle {
                color,
                background,
                font_scale,
                weight: rule.bold.unwrap_or(false).then_some(680.0),
                italic: rule.italic.unwrap_or(false),
                underline: false,
                radius,
            },
            icon_prefix,
        }
    }

    /// Computes safe pixel font size inside a host leaf.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn resolved_size(&self, host_size: f32) -> f32 {
        self.inline.resolved_size(host_size)
    }

    /// Clamps pill radius so background rectangles never bleed across lines.
    #[must_use]
    pub(crate) fn safe_radius(&self, host_line_px: f32) -> f32 {
        self.inline.safe_radius_with_cap(host_line_px, 0.26, 8.0)
    }
}

/// Resolved layout-safe box-model metrics for one user-defined custom block rule.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ResolvedCustomBlockBox {
    /// Surface fill color.
    pub background: Color,
    /// Optional border color.
    pub border_color: Option<Color>,
    /// Per-side border widths `[top, right, bottom, left]` (#594 Phase 3).
    pub border_sides: [f32; 4],
    /// Declarative border stroke style (`solid`, `dashed`, `dotted`).
    pub border_style: BorderLineStyle,
    /// Safe clamped corner radius.
    pub border_radius: f32,
    /// Optional left accent bar color.
    pub accent_bar_color: Option<Color>,
    /// Whether to draw a colored top accent bar.
    pub top_bar: bool,
    /// Outer vertical margin (above and below).
    pub margin_y: f32,
    /// Inner horizontal padding (enforces clearance from borders and accent bars).
    pub padding_x: f32,
    /// Inner vertical padding (enforces clearance from top bar and frame edges).
    pub padding_y: f32,
    /// Whether the block exposes a collapse/expand toggle header.
    pub collapsible: bool,
    /// Optional maximum card width in logical points.
    pub max_width: Option<f32>,
    /// Desired column count (`1..=4`).
    pub columns: u8,
    /// Header typography derived from the document paragraph font.
    pub header_font: TextStyle,
    /// Body typography derived from the document paragraph font.
    pub body_font: TextStyle,
}

impl ResolvedCustomBlockBox {
    /// Resolves a [`CustomBlockRule`] against `theme` and the document's `paragraph` box,
    /// enforcing strict anti-overlap padding, bar clearance, and radius bounds.
    #[must_use]
    pub(crate) fn resolve(
        rule: &CustomBlockRule,
        theme: WorkbenchTheme,
        paragraph: ResolvedBlockBox,
    ) -> Self {
        let base_tint = rule
            .background
            .as_deref()
            .and_then(|s| resolve_color_spec(s, theme));
        let background = match base_tint {
            Some(c) => mix_surface(theme.paper, c, if theme.dark { 0.08 } else { 0.09 }),
            None => theme.sunken,
        };
        let border_color = rule
            .border_color
            .as_deref()
            .and_then(|s| resolve_color_spec(s, theme))
            .map(|c| mix_surface(theme.paper, c, if theme.dark { 0.24 } else { 0.28 }));
        let border_sides = rule
            .border_sides
            .map(|s| {
                s.map(|v| {
                    if v.is_finite() {
                        v.clamp(0.0, 6.0)
                    } else {
                        0.0
                    }
                })
            })
            .unwrap_or_else(|| {
                if border_color.is_some() {
                    [1.0, 1.0, 1.0, 1.0]
                } else {
                    [0.0; 4]
                }
            });
        let border_style = rule.border_style.unwrap_or_default();
        let accent_bar_color = rule
            .accent_bar_color
            .as_deref()
            .and_then(|s| resolve_color_spec(s, theme));
        let top_bar = rule.top_bar.unwrap_or(false);
        let margin_y = rule.margin_y.unwrap_or(10.0).clamp(2.0, 48.0);

        let mut padding_x = rule.padding_x.unwrap_or(14.0).clamp(0.0, 40.0);
        let mut padding_y = rule.padding_y.unwrap_or(10.0).clamp(0.0, 32.0);
        // Geometry safety: guarantee crisp clearance from borders, surface fill, and bars.
        padding_x = padding_x.max(12.0).max(border_sides[3] + 8.0);
        if accent_bar_color.is_some() {
            padding_x = padding_x.max(14.0);
        }
        padding_y = padding_y.max(8.0).max(border_sides[0] + 6.0);
        if top_bar {
            padding_y = padding_y.max(10.0);
        }

        let body_font = paragraph.font;
        let header_size = (body_font.size * 0.96).clamp(12.0, 22.0);
        let header_font = TextStyle::new(header_size, 620.0)
            .lh((header_size * 1.4).max(header_size + 6.0).round());
        let max_safe_radius = (padding_y * 2.0 + body_font.line_px() * 0.5).min(20.0);
        let border_radius = rule
            .border_radius
            .unwrap_or(8.0)
            .clamp(0.0, max_safe_radius);
        let collapsible = rule.collapsible.unwrap_or(false);
        let max_width = rule.max_width.map(|w| w.clamp(220.0, 1600.0));
        let columns = rule.columns.unwrap_or(1).clamp(1, 4);

        Self {
            background,
            border_color,
            border_sides,
            border_style,
            border_radius,
            accent_bar_color,
            top_bar,
            margin_y,
            padding_x,
            padding_y,
            collapsible,
            max_width,
            columns,
            header_font,
            body_font,
        }
    }
}
