//! Layout-safe Markdown document stylesheet & typesetting metric solver.
//!
//! Translates [`WorkbenchTheme`], [`TypographySettings`], and user-defined
//! [`SyntaxStylesSettings`] into exact, self-consistent box-model and typography
//! metrics for every Markdown syntax construct (headings, paragraphs, quotes,
//! callouts, code blocks, tables, math blocks, thematic breaks, and inline runs).
//!
//! # Layout Safety Invariants
//!
//! Every resolved block and inline style obeys four mathematical invariants so
//! aggressive user customizations never cause overlapping glyphs, clipped cards,
//! broken carets, or uncoordinated vertical rhythm:
//!
//! 1. **Line-height headroom**: For every block, `line_height` is floored at
//!    `max(font_size * min_ratio, font_size + min_leading)`, accounting for the
//!    tallest inline span scale and any inline background pill padding inside
//!    prose blocks.
//! 2. **Border & background clearance**: Any block with a left accent bar
//!    (`border_left > 0`) enforces `padding_x >= border_left + 8.0`. Any block
//!    with a surface fill (`background.is_some()`) enforces `padding_x >= 10.0`
//!    and `padding_y >= 6.0`.
//! 3. **Unified vertical rhythm**: Block top/bottom margins are solved once and
//!    applied identically across both standard and `virtual_rows` document
//!    stacks, with `margin_top == 0.0` for the first block in the document.
//! 4. **Single-source sizing across islands**: `view.rs`, `table.rs`, `math.rs`,
//!    and `pointer.rs` all consume the same resolved sizes so inline math boxes,
//!    table cells, hit-testing, and carets stay strictly aligned.

use pica_buffer::TextSource;
use pica_editor::LeafKind;
use pica_markdown::{CustomBlockRule, CustomInlineRule, CustomSyntaxRuleSet};
use pica_settings::{
    BlockStyleOverride, InlineStyleOverride, SyntaxStylesSettings, TypographySettings,
};
use rune::{Color, TextStyle};

use crate::theme::{WorkbenchTheme, resolve_color_spec};

/// Resolved layout-safe styling for one user-defined custom inline syntax rule.
#[derive(Clone, Debug)]
pub(crate) struct ResolvedCustomInlineStyle {
    /// Foreground color (when `Some`, overrides host ink).
    pub color: Option<Color>,
    /// Optional pill background tint.
    pub background: Option<Color>,
    /// Corner radius clamped to prevent bleeding into adjacent lines.
    pub border_radius: f32,
    /// Font size multiplier relative to the host line (`0.75..=1.35`).
    pub font_scale: f32,
    /// Optional short icon/badge prefix rendered before inner text.
    pub icon_prefix: Option<String>,
    /// Optional bold override.
    pub bold: bool,
    /// Optional italic override.
    pub italic: bool,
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
            .map(|c| c.alpha(if theme.dark { 0.24 } else { 0.18 }));
        let border_radius = rule.border_radius.unwrap_or(4.0).clamp(0.0, 12.0);
        let font_scale = rule.font_scale.unwrap_or(1.0).clamp(0.75, 1.35);
        let icon_prefix = rule
            .icon_prefix
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        Self {
            color,
            background,
            border_radius,
            font_scale,
            icon_prefix,
            bold: rule.bold.unwrap_or(false),
            italic: rule.italic.unwrap_or(false),
        }
    }

    /// Computes safe pixel font size inside a host leaf.
    #[must_use]
    pub(crate) fn resolved_size(&self, host_size: f32) -> f32 {
        (host_size * self.font_scale).clamp(10.0, 56.0)
    }

    /// Clamps pill radius so background rectangles never bleed across lines.
    #[must_use]
    pub(crate) fn safe_radius(&self, host_line_px: f32) -> f32 {
        self.border_radius
            .clamp(0.0, (host_line_px * 0.26).min(8.0))
    }
}

/// Resolved layout-safe box-model metrics for one user-defined custom block rule.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ResolvedCustomBlockBox {
    /// Surface fill color.
    pub background: Color,
    /// Optional 1pt border color.
    pub border_color: Option<Color>,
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
            Some(c) => c.alpha(if theme.dark { 0.14 } else { 0.08 }),
            None => theme.sunken,
        };
        let border_color = rule
            .border_color
            .as_deref()
            .and_then(|s| resolve_color_spec(s, theme))
            .map(|c| c.alpha(if theme.dark { 0.36 } else { 0.28 }))
            .or(Some(theme.rule));
        let accent_bar_color = rule
            .accent_bar_color
            .as_deref()
            .and_then(|s| resolve_color_spec(s, theme));
        let top_bar = rule.top_bar.unwrap_or(false);
        let margin_y = rule.margin_y.unwrap_or(10.0).clamp(2.0, 48.0);

        let mut padding_x = rule.padding_x.unwrap_or(14.0).clamp(0.0, 40.0);
        let mut padding_y = rule.padding_y.unwrap_or(10.0).clamp(0.0, 32.0);
        // Geometry safety: guarantee crisp clearance from borders, surface fill, and bars.
        padding_x = padding_x.max(12.0);
        if accent_bar_color.is_some() {
            padding_x = padding_x.max(14.0);
        }
        padding_y = padding_y.max(8.0);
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
        self.radius.clamp(0.0, (host_line_px * 0.24).min(6.0))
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

/// Complete resolved Markdown document stylesheet derived from the active theme,
/// global typography settings, and per-syntax overrides.
#[derive(Clone, Copy, Debug)]
pub(crate) struct DocumentStyleSheet {
    /// Inline strong (`**...**`).
    pub strong: ResolvedInlineStyle,
    /// Inline emphasis (`*...*`).
    pub emphasis: ResolvedInlineStyle,
    /// Inline code (`` `...` ``).
    pub inline_code: ResolvedInlineStyle,
    /// Inline link (`[...](...)`).
    pub link: ResolvedInlineStyle,
    /// Inline strikethrough (`~~...~~`).
    pub strikethrough: ResolvedInlineStyle,
    /// Inline highlight (`==...==`).
    pub highlight: ResolvedInlineStyle,

    /// Heading levels 1 through 4 (levels 5–6 reuse `h4`).
    pub h1: ResolvedBlockBox,
    pub h2: ResolvedBlockBox,
    pub h3: ResolvedBlockBox,
    pub h4: ResolvedBlockBox,
    /// Standard prose paragraph.
    pub paragraph: ResolvedBlockBox,
    /// Whether `styles.paragraph.margin_bottom` was explicitly overridden by the user.
    pub paragraph_margin_bottom_explicit: bool,
    /// Blockquote container (`> ...`).
    pub quote: ResolvedBlockBox,
    /// Callout card container (`> [!NOTE] ...`).
    pub callout: ResolvedBlockBox,
    /// Fenced / indented code block.
    pub code_block: ResolvedBlockBox,
    /// 2D GFM table block.
    pub table: ResolvedBlockBox,
    /// Table header typography derived cleanly from `table`.
    pub table_header_font: TextStyle,
    /// Table body typography derived cleanly from `table`.
    pub table_body_font: TextStyle,
    /// Display math block (`$$ ... $$`).
    pub math_block: ResolvedBlockBox,
    /// Thematic break (`---`).
    pub thematic_break: ResolvedBlockBox,
}

impl DocumentStyleSheet {
    /// Solves every block and inline syntax metric with strict anti-overlap guarantees.
    #[must_use]
    pub(crate) fn resolve(
        theme: WorkbenchTheme,
        typography: &TypographySettings,
        styles: &SyntaxStylesSettings,
    ) -> Self {
        Self::resolve_with_custom_syntax(theme, typography, styles, &CustomSyntaxRuleSet::default())
    }

    /// Solves every block and inline syntax metric while automatically expanding
    /// line-height headroom for any active user-defined custom inline rules
    /// (`font_scale` and background pill padding) so custom tags never overlap.
    #[must_use]
    pub(crate) fn resolve_with_custom_syntax(
        theme: WorkbenchTheme,
        typography: &TypographySettings,
        styles: &SyntaxStylesSettings,
        custom_rules: &CustomSyntaxRuleSet,
    ) -> Self {
        let base_size = typography.font_size.clamp(10.0, 32.0);
        let base_lh = typography.line_height.clamp(1.2, 2.2);
        let base_gap = typography.paragraph_spacing.clamp(0.0, 32.0);
        let tracking = typography.letter_spacing.clamp(0.0, 4.0);

        let strong = resolve_inline(
            &styles.strong,
            theme,
            InlineDefaults {
                color: Some(theme.strong),
                background: None,
                font_scale: 1.0,
                weight: Some(680.0),
                italic: false,
                underline: false,
                radius: 3.0,
            },
        );
        let emphasis = resolve_inline(
            &styles.emphasis,
            theme,
            InlineDefaults {
                color: None,
                background: None,
                font_scale: 1.0,
                weight: None,
                italic: true,
                underline: false,
                radius: 3.0,
            },
        );
        let default_code_bg = if theme.dark {
            theme.ink.alpha(0.085)
        } else {
            theme.ink.alpha(0.055)
        };
        let inline_code = resolve_inline(
            &styles.inline_code,
            theme,
            InlineDefaults {
                color: Some(theme.syntax.code),
                background: Some(default_code_bg),
                font_scale: 0.88,
                weight: None,
                italic: false,
                underline: false,
                radius: 4.0,
            },
        );
        let link = resolve_inline(
            &styles.link,
            theme,
            InlineDefaults {
                color: Some(theme.accent),
                background: None,
                font_scale: 1.0,
                weight: None,
                italic: false,
                underline: true,
                radius: 3.0,
            },
        );
        let strikethrough = resolve_inline(
            &styles.strikethrough,
            theme,
            InlineDefaults {
                color: Some(theme.muted),
                background: None,
                font_scale: 1.0,
                weight: None,
                italic: false,
                underline: false,
                radius: 3.0,
            },
        );
        let default_highlight_bg = if theme.dark {
            rune::oklcha(0.78, 0.14, 82.0, 0.24)
        } else {
            rune::oklcha(0.86, 0.14, 86.0, 0.36)
        };
        let highlight = resolve_inline(
            &styles.highlight,
            theme,
            InlineDefaults {
                color: Some(theme.ink),
                background: Some(default_highlight_bg),
                font_scale: 1.0,
                weight: None,
                italic: false,
                underline: false,
                radius: 3.0,
            },
        );

        // Compute prose inline headroom so enlarged or pill-backed inline spans
        // (both built-in and user-defined custom inline rules) can NEVER collide
        // across wrapped lines.
        let custom_max_scale = custom_rules
            .inline
            .iter()
            .filter(|r| r.enabled)
            .filter_map(|r| r.font_scale)
            .filter(|s| s.is_finite())
            .map(|s| s.clamp(0.75, 1.35))
            .fold(1.0_f32, f32::max);
        let custom_has_pill = custom_rules
            .inline
            .iter()
            .any(|r| r.enabled && r.background.is_some());

        let max_inline_scale = [
            strong.font_scale,
            emphasis.font_scale,
            inline_code.font_scale,
            link.font_scale,
            strikethrough.font_scale,
            highlight.font_scale,
            custom_max_scale,
        ]
        .into_iter()
        .fold(1.0_f32, f32::max);
        let has_prose_pill = strong.background.is_some()
            || emphasis.background.is_some()
            || inline_code.background.is_some()
            || link.background.is_some()
            || highlight.background.is_some()
            || custom_has_pill;

        let paragraph = resolve_block(
            &styles.paragraph,
            theme,
            base_size,
            tracking,
            max_inline_scale,
            has_prose_pill,
            BlockDefaults {
                color: theme.ink,
                background: None,
                accent_color: theme.accent,
                font_scale: 1.0,
                line_height: base_lh,
                weight: 400.0,
                italic: false,
                mono: false,
                tracking_scale: 1.0,
                margin_top: 0.0,
                margin_bottom: (base_gap + 2.0).clamp(4.0, 28.0),
                padding_x: 0.0,
                padding_y: 0.0,
                border_left: 0.0,
                border_bottom: 0.0,
                radius: 0.0,
            },
        );

        let h1 = resolve_block(
            &styles.h1,
            theme,
            base_size,
            tracking,
            max_inline_scale,
            false,
            BlockDefaults {
                color: theme.syntax.heading,
                background: None,
                accent_color: theme.rule.alpha(0.65),
                font_scale: 1.72,
                line_height: 1.30,
                weight: 700.0,
                italic: false,
                mono: false,
                tracking_scale: 0.5,
                margin_top: (base_gap * 1.8 + 8.0).clamp(12.0, 30.0),
                margin_bottom: (base_gap + 4.0).clamp(6.0, 22.0),
                padding_x: 0.0,
                padding_y: 0.0,
                border_left: 0.0,
                border_bottom: 1.0,
                radius: 0.0,
            },
        );

        let h2 = resolve_block(
            &styles.h2,
            theme,
            base_size,
            tracking,
            max_inline_scale,
            false,
            BlockDefaults {
                color: theme.syntax.heading,
                background: None,
                accent_color: theme.rule.alpha(0.5),
                font_scale: 1.38,
                line_height: 1.32,
                weight: 660.0,
                italic: false,
                mono: false,
                tracking_scale: 0.5,
                margin_top: (base_gap * 2.0 + 8.0).clamp(12.0, 30.0),
                margin_bottom: (base_gap + 1.0).clamp(5.0, 20.0),
                padding_x: 0.0,
                padding_y: 0.0,
                border_left: 0.0,
                border_bottom: 0.0,
                radius: 0.0,
            },
        );

        let h3 = resolve_block(
            &styles.h3,
            theme,
            base_size,
            tracking,
            max_inline_scale,
            false,
            BlockDefaults {
                color: theme.syntax.heading,
                background: None,
                accent_color: theme.rule.alpha(0.45),
                font_scale: 1.16,
                line_height: 1.35,
                weight: 620.0,
                italic: false,
                mono: false,
                tracking_scale: 0.5,
                margin_top: (base_gap * 1.4 + 5.0).clamp(8.0, 24.0),
                margin_bottom: base_gap.clamp(4.0, 16.0),
                padding_x: 0.0,
                padding_y: 0.0,
                border_left: 0.0,
                border_bottom: 0.0,
                radius: 0.0,
            },
        );

        let h4 = resolve_block(
            &styles.h4,
            theme,
            base_size,
            tracking,
            max_inline_scale,
            false,
            BlockDefaults {
                color: theme.syntax.heading,
                background: None,
                accent_color: theme.rule.alpha(0.45),
                font_scale: 1.04,
                line_height: 1.38,
                weight: 600.0,
                italic: false,
                mono: false,
                tracking_scale: 0.5,
                margin_top: (base_gap + 3.0).clamp(6.0, 18.0),
                margin_bottom: (base_gap * 0.8).clamp(3.0, 14.0),
                padding_x: 0.0,
                padding_y: 0.0,
                border_left: 0.0,
                border_bottom: 0.0,
                radius: 0.0,
            },
        );

        let quote = resolve_block(
            &styles.quote,
            theme,
            base_size,
            tracking,
            max_inline_scale,
            has_prose_pill,
            BlockDefaults {
                color: theme.ink.alpha(0.86),
                background: None,
                accent_color: theme.accent.alpha(0.50),
                font_scale: 0.98,
                line_height: base_lh,
                weight: 400.0,
                italic: false,
                mono: false,
                tracking_scale: 1.0,
                margin_top: (base_gap * 0.6).clamp(2.0, 16.0),
                margin_bottom: (base_gap + 4.0).clamp(6.0, 32.0),
                padding_x: 16.0,
                padding_y: 4.0,
                border_left: 3.0,
                border_bottom: 0.0,
                radius: 4.0,
            },
        );

        let callout = resolve_block(
            &styles.callout,
            theme,
            base_size,
            tracking,
            max_inline_scale,
            has_prose_pill,
            BlockDefaults {
                color: theme.ink,
                background: None,
                accent_color: theme.accent,
                font_scale: 0.98,
                line_height: base_lh,
                weight: 400.0,
                italic: false,
                mono: false,
                tracking_scale: 1.0,
                margin_top: (base_gap * 0.6).clamp(2.0, 16.0),
                margin_bottom: (base_gap + 6.0).clamp(8.0, 32.0),
                padding_x: 14.0,
                padding_y: 10.0,
                border_left: 3.0,
                border_bottom: 0.0,
                radius: 8.0,
            },
        );

        let code_block = resolve_block(
            &styles.code_block,
            theme,
            base_size,
            tracking,
            1.0,
            false,
            BlockDefaults {
                color: theme.ink,
                background: Some(theme.sunken),
                accent_color: theme.rule.alpha(0.55),
                font_scale: 0.875,
                line_height: 1.62,
                weight: 400.0,
                italic: false,
                mono: true,
                tracking_scale: 0.5,
                margin_top: (base_gap * 0.6).clamp(2.0, 16.0),
                margin_bottom: (base_gap + 6.0).clamp(8.0, 32.0),
                padding_x: 16.0,
                padding_y: 12.0,
                border_left: 0.0,
                border_bottom: 0.0,
                radius: 8.0,
            },
        );

        let table = resolve_block(
            &styles.table,
            theme,
            base_size,
            tracking,
            max_inline_scale,
            has_prose_pill,
            BlockDefaults {
                color: theme.ink,
                background: None,
                accent_color: theme.rule,
                font_scale: 0.84375,
                line_height: 1.48,
                weight: 400.0,
                italic: false,
                mono: false,
                tracking_scale: 0.5,
                margin_top: (base_gap * 0.7).clamp(4.0, 18.0),
                margin_bottom: (base_gap + 8.0).clamp(10.0, 32.0),
                padding_x: 14.0,
                padding_y: 9.0,
                border_left: 0.0,
                border_bottom: 1.0,
                radius: 6.0,
            },
        );
        let table_body_size = table.font.size.clamp(11.0, 24.0);
        let table_body_lh = (table_body_size * 1.48)
            .max(table_body_size * max_inline_scale * 1.24)
            .max(table_body_size + 5.0)
            .round();
        let table_body_font = TextStyle::new(table_body_size, table.font.weight).lh(table_body_lh);
        let table_header_size = (table_body_size - 1.0).clamp(10.5, 22.0);
        let table_header_lh = (table_header_size * 1.44)
            .max(table_header_size + 5.0)
            .round();
        let table_header_font = TextStyle::new(table_header_size, 580.0).lh(table_header_lh);

        let math_block_scale = styles
            .math_block
            .font_scale
            .unwrap_or(crate::rich_islands::math::BLOCK_MATH_SCALE)
            .clamp(0.75, 2.50);
        let math_block = resolve_block(
            &styles.math_block,
            theme,
            base_size,
            tracking,
            1.0,
            false,
            BlockDefaults {
                color: theme.ink,
                background: Some(theme.sunken.alpha(if theme.dark { 0.55 } else { 0.45 })),
                accent_color: theme.rule.alpha(0.55),
                font_scale: math_block_scale,
                line_height: 1.45,
                weight: 400.0,
                italic: false,
                mono: false,
                tracking_scale: 0.0,
                margin_top: (base_gap * 0.7).clamp(4.0, 18.0),
                margin_bottom: (base_gap + 6.0).clamp(8.0, 32.0),
                padding_x: 16.0,
                padding_y: 14.0,
                border_left: 0.0,
                border_bottom: 0.0,
                radius: 8.0,
            },
        );

        let thematic_break = resolve_block(
            &styles.thematic_break,
            theme,
            base_size,
            tracking,
            1.0,
            false,
            BlockDefaults {
                color: theme.rule,
                background: None,
                accent_color: theme.rule,
                font_scale: 1.0,
                line_height: 1.2,
                weight: 400.0,
                italic: false,
                mono: false,
                tracking_scale: 0.0,
                margin_top: (base_gap + 6.0).clamp(8.0, 28.0),
                margin_bottom: (base_gap + 6.0).clamp(8.0, 28.0),
                padding_x: 0.0,
                padding_y: 0.0,
                border_left: 0.0,
                border_bottom: 1.0,
                radius: 0.0,
            },
        );

        Self {
            strong,
            emphasis,
            inline_code,
            link,
            strikethrough,
            highlight,
            h1,
            h2,
            h3,
            h4,
            paragraph,
            paragraph_margin_bottom_explicit: styles.paragraph.margin_bottom.is_some(),
            quote,
            callout,
            code_block,
            table,
            table_header_font,
            table_body_font,
            math_block,
            thematic_break,
        }
    }

    /// Returns the resolved heading block box for heading `level` (`1..=6`).
    #[must_use]
    pub(crate) const fn heading(&self, level: u8) -> ResolvedBlockBox {
        match level {
            1 => self.h1,
            2 => self.h2,
            3 => self.h3,
            _ => self.h4,
        }
    }

    /// Returns the resolved block box matching a presentation [`LeafKind`].
    #[must_use]
    pub(crate) const fn block_for_leaf(&self, kind: &LeafKind) -> ResolvedBlockBox {
        match kind {
            LeafKind::Heading { level } => self.heading(*level),
            LeafKind::CodeBlock { .. } | LeafKind::Frontmatter | LeafKind::HtmlBlock => {
                self.code_block
            }
            LeafKind::Table => self.table,
            LeafKind::MathBlock => self.math_block,
            LeafKind::ThematicBreak => self.thematic_break,
            LeafKind::Paragraph
            | LeafKind::CalloutTitle { .. }
            | LeafKind::Definition
            | LeafKind::Blank
            | LeafKind::ContainerLine => self.paragraph,
        }
    }

    /// Returns the exact inline-math font size for a leaf, synchronized across
    /// `view.rs`, `pointer.rs`, and `math.rs` background CST pre-warming.
    #[must_use]
    pub(crate) fn inline_math_size(&self, kind: &LeafKind) -> f32 {
        match kind {
            LeafKind::Heading { level } => {
                (self.heading(*level).font.size * 0.90).max(self.paragraph.font.size)
            }
            LeafKind::Table => self.table_body_font.size,
            _ => self.paragraph.font.size,
        }
    }

    /// Estimated average row height for `El::virtual_rows`, calibrated to the
    /// resolved paragraph metrics so virtual scrolling stays smooth across any
    /// custom typography or margin overrides.
    #[must_use]
    pub(crate) fn virtual_row_height_estimate(&self) -> f32 {
        (self.paragraph.font.line_px() * 2.2
            + self.paragraph.margin_top
            + self.paragraph.margin_bottom
            + self.paragraph.padding_y * 2.0)
            .max(36.0)
    }

    /// Effective bottom margin emitted by top-level block `block_index` in
    /// rendered (`LiveWysiwyg` / `Reading`) mode, mirroring `render_semantic_block`
    /// in O(1) without building the block's element tree.
    #[must_use]
    pub(crate) fn effective_top_level_margin_bottom(
        &self,
        syntax: &pica_markdown::SyntaxTree,
        text: &pica_buffer::Rope,
        block_index: usize,
        policy: pica_editor::ProjectionPolicy,
        frontmatter_card_shown: bool,
    ) -> f32 {
        use pica_markdown::SyntaxKind;
        if !policy.is_rendered() {
            return 0.0;
        }
        let Some(kind) = syntax.top_level_kind(block_index) else {
            return 0.0;
        };
        match kind {
            SyntaxKind::BlankLines => 0.0,
            SyntaxKind::Frontmatter => {
                if frontmatter_card_shown {
                    0.0
                } else {
                    self.code_block.margin_bottom
                }
            }
            SyntaxKind::Heading => {
                let level = heading_level_for_block(syntax, text, block_index);
                self.heading(level).margin_bottom
            }
            SyntaxKind::FencedCodeBlock | SyntaxKind::IndentedCodeBlock | SyntaxKind::HtmlBlock => {
                self.code_block.margin_bottom
            }
            SyntaxKind::Table => self.table.margin_bottom,
            SyntaxKind::MathBlock => self.math_block.margin_bottom,
            SyntaxKind::ThematicBreak => self.thematic_break.margin_bottom,
            SyntaxKind::Callout => self.callout.margin_bottom,
            SyntaxKind::BlockQuote => {
                if block_looks_like_callout(syntax, text, block_index) {
                    self.callout.margin_bottom
                } else {
                    self.quote.margin_bottom
                }
            }
            SyntaxKind::Paragraph => {
                let plain_live_paragraph = !policy.is_read_only()
                    && !self.paragraph_margin_bottom_explicit
                    && self.paragraph.background.is_none()
                    && self.paragraph.border_left == 0.0;
                if plain_live_paragraph {
                    0.0
                } else {
                    self.paragraph.margin_bottom
                }
            }
            _ => self.paragraph.margin_bottom,
        }
    }

    /// Returns `(is_first_visible, prev_margin_bottom)` for CSS-style vertical
    /// margin collapsing before `block_index`. Skips a single-newline Markdown
    /// `BlankLines` separator so both `LiveWysiwyg` and `Reading` collapse
    /// `prev.margin_bottom` with `next.margin_top` identically across standard
    /// and `virtual_rows` document pipelines, while preserving intentional
    /// multi-blank-line breaks (`>= 2` newlines).
    #[must_use]
    pub(crate) fn preceding_block_margin_bottom(
        &self,
        syntax: &pica_markdown::SyntaxTree,
        text: &pica_buffer::Rope,
        block_index: usize,
        policy: pica_editor::ProjectionPolicy,
        frontmatter_card_shown: bool,
        frontmatter_gap: f32,
    ) -> (bool, f32) {
        use pica_markdown::SyntaxKind;
        if !policy.is_rendered() || block_index == 0 {
            return (block_index == 0, 0.0);
        }
        let mut prev = block_index - 1;
        if syntax.top_level_kind(prev) == Some(SyntaxKind::BlankLines) {
            let newlines = syntax.top_level_range(prev).map_or(0, |r| {
                text.slice(r)
                    .as_bytes()
                    .iter()
                    .filter(|&&b| b == b'\n')
                    .count()
            });
            if newlines > 1 {
                return (false, 0.0);
            }
            if prev == 0 {
                return (true, 0.0);
            }
            prev -= 1;
        }
        if syntax.top_level_kind(prev) == Some(SyntaxKind::Frontmatter) && frontmatter_card_shown {
            return (false, frontmatter_gap.max(0.0));
        }
        let mb = self.effective_top_level_margin_bottom(
            syntax,
            text,
            prev,
            policy,
            frontmatter_card_shown,
        );
        (false, mb)
    }
}

fn heading_level_for_block(
    syntax: &pica_markdown::SyntaxTree,
    text: &pica_buffer::Rope,
    block_index: usize,
) -> u8 {
    let Some(range) = syntax.top_level_range(block_index) else {
        return 1;
    };
    let raw = text.slice(range);
    let trimmed = raw.trim_start_matches(' ');
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes) {
        return hashes as u8;
    }
    // Setext heading: inspect final non-empty line for `=` (H1) vs `-` (H2).
    if let Some(last) = raw.lines().rev().find(|l| !l.trim().is_empty()) {
        let first = last.trim_start().as_bytes().first().copied();
        if first == Some(b'-') {
            return 2;
        }
    }
    1
}

fn block_looks_like_callout(
    syntax: &pica_markdown::SyntaxTree,
    text: &pica_buffer::Rope,
    block_index: usize,
) -> bool {
    let Some(range) = syntax.top_level_range(block_index) else {
        return false;
    };
    let raw = text.slice(range);
    let Some(first_line) = raw.lines().next() else {
        return false;
    };
    let after_gt = first_line
        .trim_start()
        .strip_prefix('>')
        .map(str::trim_start)
        .unwrap_or("");
    after_gt.starts_with("[!")
}

struct InlineDefaults {
    color: Option<Color>,
    background: Option<Color>,
    font_scale: f32,
    weight: Option<f32>,
    italic: bool,
    underline: bool,
    radius: f32,
}

fn resolve_inline(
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
        .map(|c| c.alpha(if theme.dark { 0.18 } else { 0.12 }))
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

struct BlockDefaults {
    color: Color,
    background: Option<Color>,
    accent_color: Color,
    font_scale: f32,
    line_height: f32,
    weight: f32,
    italic: bool,
    mono: bool,
    tracking_scale: f32,
    margin_top: f32,
    margin_bottom: f32,
    padding_x: f32,
    padding_y: f32,
    border_left: f32,
    border_bottom: f32,
    radius: f32,
}

fn resolve_block(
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
        .map(|c| c.alpha(if theme.dark { 0.16 } else { 0.10 }))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_height_never_overlaps_even_under_extreme_inline_and_heading_scales() {
        let theme = WorkbenchTheme::new(true);
        let typography = TypographySettings {
            font_size: 18.0,
            line_height: 1.2, // minimum legal line height
            ..TypographySettings::default()
        };
        let mut styles = SyntaxStylesSettings::default();
        styles.strong.font_scale = Some(1.25);
        styles.strong.background = Some("amber".to_owned());
        styles.h1.font_scale = Some(2.5);
        styles.h1.line_height = Some(1.15);

        let sheet = DocumentStyleSheet::resolve(theme, &typography, &styles);

        // Paragraph must expand line_height above 1.25x bold + pill headroom so lines never overlap.
        let bold_px = sheet.strong.resolved_size(sheet.paragraph.font.size);
        assert!(
            sheet.paragraph.font.line_px() >= bold_px + 5.0,
            "paragraph line_px ({}) must exceed scaled bold size ({bold_px}) with headroom",
            sheet.paragraph.font.line_px()
        );

        // H1 at 2.5x must still maintain >= 1.22x line height.
        assert!(sheet.h1.font.size >= 40.0);
        assert!(
            sheet.h1.font.line_px() >= sheet.h1.font.size * 1.22,
            "H1 line_px ({}) must exceed 1.22 * size ({})",
            sheet.h1.font.line_px(),
            sheet.h1.font.size
        );
        // First block collapses margin_top cleanly to 0.
        assert_eq!(sheet.h1.effective_margin_top(true), 0.0);
        assert!(sheet.h1.effective_margin_top(false) > 0.0);
        assert!(sheet.h1.single_line_outer_height(false) > sheet.h1.single_line_outer_height(true));
        assert!(sheet.h1.single_line_outer_height(true) >= sheet.h1.font.line_px());
    }

    #[test]
    fn borders_and_backgrounds_enforce_minimum_text_clearance() {
        let theme = WorkbenchTheme::new(false);
        let typography = TypographySettings::default();
        let mut styles = SyntaxStylesSettings::default();
        styles.quote.border_left = Some(6.0);
        styles.quote.padding_x = Some(0.0); // hostile zero padding
        styles.paragraph.background = Some("indigo".to_owned());
        styles.paragraph.padding_x = Some(0.0);
        styles.paragraph.padding_y = Some(0.0);

        let sheet = DocumentStyleSheet::resolve(theme, &typography, &styles);
        assert!(
            sheet.quote.padding_x >= 14.0,
            "left border (6px) must force padding_x >= 14px; got {}",
            sheet.quote.padding_x
        );
        assert!(
            sheet.paragraph.padding_x >= 10.0 && sheet.paragraph.padding_y >= 6.0,
            "background fill must enforce non-zero padding; got ({}, {})",
            sheet.paragraph.padding_x,
            sheet.paragraph.padding_y
        );
    }

    #[test]
    fn strong_defaults_to_distinct_color_and_accepts_custom_hex_and_tokens() {
        let dark = WorkbenchTheme::new(true);
        let light = WorkbenchTheme::new(false);
        let typo = TypographySettings::default();

        let dark_sheet = DocumentStyleSheet::resolve(dark, &typo, &SyntaxStylesSettings::default());
        assert_ne!(dark_sheet.strong.color, Some(dark.ink));

        let light_sheet =
            DocumentStyleSheet::resolve(light, &typo, &SyntaxStylesSettings::default());
        assert_ne!(light_sheet.strong.color, Some(light.ink));

        let mut custom = SyntaxStylesSettings::default();
        custom.strong.color = Some("#FF6B4A".to_owned());
        let custom_sheet = DocumentStyleSheet::resolve(dark, &typo, &custom);
        assert_eq!(
            custom_sheet.strong.color,
            crate::theme::parse_hex_color("#FF6B4A")
        );
    }

    #[test]
    fn custom_inline_font_scale_and_block_clearance_expand_line_height_safely() {
        let theme = WorkbenchTheme::new(false);
        let typography = TypographySettings {
            font_size: 16.0,
            line_height: 1.2,
            ..TypographySettings::default()
        };
        let rules = CustomSyntaxRuleSet {
            inline: vec![CustomInlineRule {
                id: "large-pill".to_owned(),
                name: "Big Tag".to_owned(),
                font_scale: Some(1.30),
                background: Some("amber".to_owned()),
                ..CustomInlineRule::default()
            }],
            block: vec![CustomBlockRule {
                padding_x: Some(0.0),
                padding_y: Some(0.0),
                accent_bar_color: Some("indigo".to_owned()),
                top_bar: Some(true),
                ..CustomBlockRule::preset_card()
            }],
        };
        let sheet = DocumentStyleSheet::resolve_with_custom_syntax(
            theme,
            &typography,
            &SyntaxStylesSettings::default(),
            &rules,
        );
        let inline_style = ResolvedCustomInlineStyle::resolve(&rules.inline[0], theme);
        let scaled_px = inline_style.resolved_size(sheet.paragraph.font.size);
        assert!(
            sheet.paragraph.font.line_px() >= scaled_px + 4.0,
            "paragraph line_px ({}) must exceed custom inline size ({scaled_px}) with headroom",
            sheet.paragraph.font.line_px()
        );

        let block_box = ResolvedCustomBlockBox::resolve(&rules.block[0], theme, sheet.paragraph);
        assert!(block_box.padding_x >= 14.0);
        assert!(block_box.padding_y >= 10.0);
        assert!(block_box.top_bar);
        assert!(block_box.accent_bar_color.is_some());
    }

    #[test]
    fn css_margin_collapsing_eliminates_double_block_gaps() {
        let theme = WorkbenchTheme::new(true);
        let typo = TypographySettings::default();
        let sheet = DocumentStyleSheet::resolve(theme, &typo, &SyntaxStylesSettings::default());
        let src = "# Heading 1\n\n## Heading 2\n\n> A quote\n\n```rust\nlet x = 1;\n```\n\n\n### After double blank\n";
        let rope = pica_buffer::Rope::from(src);
        let syntax = pica_markdown::SyntaxTree::parse(&rope, pica_markdown::DialectFlags::pica());

        let mut heading2_idx = None;
        let mut code_idx = None;
        let mut heading3_idx = None;
        for i in 0..syntax.top_level_count() {
            let kind = syntax.top_level_kind(i);
            if kind == Some(pica_markdown::SyntaxKind::Heading) && i > 0 && heading2_idx.is_none() {
                heading2_idx = Some(i);
            } else if kind == Some(pica_markdown::SyntaxKind::FencedCodeBlock) {
                code_idx = Some(i);
            } else if kind == Some(pica_markdown::SyntaxKind::Heading) && heading2_idx.is_some() {
                heading3_idx = Some(i);
            }
        }
        let h2_idx = heading2_idx.expect("H2 block");
        let c_idx = code_idx.expect("code block");
        let h3_idx = heading3_idx.expect("H3 block");

        // Block 0 collapses margin_top to 0.
        assert_eq!(sheet.h1.collapsed_margin_top(true, 0.0), 0.0);

        // H1 -> (single blank) -> H2: prev_mb + collapsed_mt == max(h1.mb, h2.mt) < h1.mb + h2.mt.
        for policy in [
            pica_editor::ProjectionPolicy::LiveWysiwyg,
            pica_editor::ProjectionPolicy::Reading,
        ] {
            let (first, prev_mb) =
                sheet.preceding_block_margin_bottom(&syntax, &rope, h2_idx, policy, false, 0.0);
            assert!(!first);
            assert!((prev_mb - sheet.h1.margin_bottom).abs() < 0.01);
            let mt = sheet.h2.collapsed_margin_top(first, prev_mb);
            let combined = prev_mb + mt;
            let expected = sheet.h1.margin_bottom.max(sheet.h2.margin_top);
            assert!(
                (combined - expected).abs() < 0.01,
                "H1->H2 collapsed gap must equal max(mb, mt)={expected}, got {combined}"
            );
            assert!(combined < sheet.h1.margin_bottom + sheet.h2.margin_top);

            // Quote -> (single blank) -> CodeBlock collapses cleanly.
            let (c_first, q_mb) =
                sheet.preceding_block_margin_bottom(&syntax, &rope, c_idx, policy, false, 0.0);
            assert!(!c_first);
            assert!((q_mb - sheet.quote.margin_bottom).abs() < 0.01);
            let c_mt = sheet.code_block.collapsed_margin_top(c_first, q_mb);
            assert!(
                ((q_mb + c_mt) - sheet.quote.margin_bottom.max(sheet.code_block.margin_top)).abs()
                    < 0.01
            );

            // Double blank line (\n\n\n) before H3 does NOT collapse against code block's mb.
            let (h3_first, before_h3_mb) =
                sheet.preceding_block_margin_bottom(&syntax, &rope, h3_idx, policy, false, 0.0);
            assert!(!h3_first);
            assert_eq!(before_h3_mb, 0.0);
            assert_eq!(
                sheet.h3.collapsed_margin_top(h3_first, before_h3_mb),
                sheet.h3.margin_top
            );
        }
    }
}
