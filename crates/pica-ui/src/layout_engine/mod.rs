//! Layout-safe Markdown document stylesheet & typesetting metric solver (#594).
//!
//! Modularized into six cohesive units:
//! - `box_model`: `ResolvedBlockBox` (with `anchor_top_offset`), `ResolvedInlineStyle`
//! - `page_rail`: `ResolvedPageRail` (0px horizontal jitter + narrow-split backoff)
//! - `rules`: `ResolvedLineRules` (centralized dividers, rails, and margin inks)
//! - `margin_collapse`: O(1) CST block box lookup and vertical margin collapsing
//! - `custom`: Layer 2 `ResolvedCustomInlineStyle` and `ResolvedCustomBlockBox`
//! - `sniper`: Deterministic Layout Margin Sniper (beam-search constraint stress-tester)

mod box_model;
mod custom;
mod margin_collapse;
mod page_rail;
mod rules;
#[cfg(test)]
pub(crate) mod sniper;

use pica_editor::LeafKind;
use pica_markdown::CustomSyntaxRuleSet;
use pica_settings::{SyntaxStylesSettings, TypographySettings};
use rune::{Color, TextStyle};

use crate::theme::WorkbenchTheme;

use self::box_model::{BlockDefaults, InlineDefaults, resolve_block, resolve_inline};

pub(crate) use self::box_model::{ResolvedBlockBox, ResolvedInlineStyle};
pub(crate) use self::custom::{ResolvedCustomBlockBox, ResolvedCustomInlineStyle};
pub(crate) use self::page_rail::ResolvedPageRail;
pub(crate) use self::rules::ResolvedLineRules;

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
    /// Centralized stroke, divider, and margin-rail line tokens (#594 Phase 1).
    pub lines: ResolvedLineRules,
}

impl DocumentStyleSheet {
    /// Default stylesheet for `theme` using default typography and syntax overrides.
    #[must_use]
    pub(crate) fn default_for_theme(theme: WorkbenchTheme) -> Self {
        Self::resolve(
            theme,
            &TypographySettings::default(),
            &SyntaxStylesSettings::default(),
        )
    }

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
                weight: Some(700.0),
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
            rune::oklch(0.286, 0.008, 255.0)
        } else {
            rune::oklch(0.956, 0.004, 255.0)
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
                radius: 3.0,
            },
        );
        let link = resolve_inline(
            &styles.link,
            theme,
            InlineDefaults {
                color: Some(theme.syntax.link),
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
            rune::oklch(0.320, 0.026, 84.0)
        } else {
            rune::oklch(0.958, 0.022, 90.0)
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
                radius: 2.5,
            },
        );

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
                font_scale: 1.80,
                line_height: 1.30,
                weight: 700.0,
                italic: false,
                mono: false,
                tracking_scale: 0.5,
                margin_top: (base_gap * 2.4 + 12.0).clamp(18.0, 36.0),
                margin_bottom: (base_gap + 6.0).clamp(8.0, 24.0),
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
                accent_color: theme.rule.alpha(0.45),
                font_scale: 1.40,
                line_height: 1.32,
                weight: 660.0,
                italic: false,
                mono: false,
                tracking_scale: 0.5,
                margin_top: (base_gap * 2.0 + 10.0).clamp(16.0, 32.0),
                margin_bottom: (base_gap + 2.0).clamp(6.0, 20.0),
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
                font_scale: 1.18,
                line_height: 1.35,
                weight: 630.0,
                italic: false,
                mono: false,
                tracking_scale: 0.5,
                margin_top: (base_gap * 1.5 + 6.0).clamp(10.0, 26.0),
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
                margin_top: (base_gap + 4.0).clamp(8.0, 20.0),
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
                color: theme.ink.alpha(0.76),
                background: None,
                accent_color: rune::oklch(if theme.dark { 0.40 } else { 0.80 }, 0.005, 255.0),
                font_scale: 0.98,
                line_height: base_lh,
                weight: 400.0,
                italic: false,
                mono: false,
                tracking_scale: 1.0,
                margin_top: (base_gap * 0.6).clamp(2.0, 16.0),
                margin_bottom: (base_gap + 4.0).clamp(6.0, 32.0),
                padding_x: 16.0,
                padding_y: 2.0,
                border_left: 1.5,
                border_bottom: 0.0,
                radius: 0.0,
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
                accent_color: theme.muted,
                font_scale: 0.98,
                line_height: base_lh,
                weight: 400.0,
                italic: false,
                mono: false,
                tracking_scale: 1.0,
                margin_top: (base_gap * 0.6).clamp(2.0, 16.0),
                margin_bottom: (base_gap + 6.0).clamp(8.0, 32.0),
                padding_x: 16.0,
                padding_y: 12.0,
                border_left: 0.0,
                border_bottom: 0.0,
                radius: 3.0,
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
                accent_color: Color::TRANSPARENT,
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
                radius: 3.0,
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
                background: None,
                accent_color: Color::TRANSPARENT,
                font_scale: math_block_scale,
                line_height: 1.45,
                weight: 400.0,
                italic: false,
                mono: false,
                tracking_scale: 0.0,
                margin_top: (base_gap * 0.7).clamp(4.0, 18.0),
                margin_bottom: (base_gap + 6.0).clamp(8.0, 32.0),
                padding_x: 12.0,
                padding_y: 12.0,
                border_left: 0.0,
                border_bottom: 0.0,
                radius: 6.0,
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
        let lines = ResolvedLineRules::resolve(theme, thematic_break);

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
            lines,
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

    /// Single-source height of one blank separator line shared identically across
    /// `LiveWysiwyg` and `Reading` modes so toggling modes produces 0px vertical
    /// jump while keeping Enter/caret motion on blank lines full-height (#598 M1.4).
    #[must_use]
    pub(crate) fn single_blank_line_height(&self) -> f32 {
        self.paragraph.font.line_px()
    }

    /// Total height of a `BlankLines` block with `newline_count` line breaks in
    /// rendered (`LiveWysiwyg` / `Reading`) mode (#598 M1.4).
    #[must_use]
    pub(crate) fn blank_lines_height(&self, newline_count: usize) -> f32 {
        (newline_count.max(1) as f32) * self.single_blank_line_height()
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
}

#[cfg(test)]
#[path = "../layout_engine_tests.rs"]
mod tests;
