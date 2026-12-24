//! Match output and per-instance attribute override types for custom syntax rules.

use std::ops::Range;

use super::schema::CustomBlockRule;

/// Optional per-instance block attribute overrides parsed from `{key=value ...}`
/// on a custom block's opening fence line.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BlockAttributeOverrides {
    /// Overridden background color.
    pub background: Option<String>,
    /// Overridden border color.
    pub border_color: Option<String>,
    /// Overridden border radius.
    pub border_radius: Option<f32>,
    /// Overridden left accent bar color.
    pub accent_bar_color: Option<String>,
    /// Overridden top bar flag.
    pub top_bar: Option<bool>,
    /// Overridden vertical margin.
    pub margin_y: Option<f32>,
    /// Overridden horizontal padding.
    pub padding_x: Option<f32>,
    /// Overridden vertical padding.
    pub padding_y: Option<f32>,
    /// Overridden collapsible flag.
    pub collapsible: Option<bool>,
    /// Overridden default collapsed flag.
    pub default_collapsed: Option<bool>,
    /// Overridden max width.
    pub max_width: Option<f32>,
    /// Overridden columns count.
    pub columns: Option<u8>,
}

impl BlockAttributeOverrides {
    /// Applies these per-block overrides on top of a [`CustomBlockRule`], returning
    /// the effective rule attributes for this block instance.
    #[must_use]
    pub fn apply_to(&self, rule: &CustomBlockRule) -> CustomBlockRule {
        let mut out = rule.clone();
        macro_rules! override_opt {
            (clone: $($field:ident),+) => {
                $(if self.$field.is_some() { out.$field.clone_from(&self.$field); })+
            };
            (copy: $($field:ident),+) => {
                $(if self.$field.is_some() { out.$field = self.$field; })+
            };
        }
        override_opt!(clone: background, border_color, accent_bar_color);
        override_opt!(copy:
            border_radius, top_bar, margin_y, padding_x, padding_y,
            collapsible, default_collapsed, max_width, columns
        );
        out
    }
}

/// One matched custom inline syntax span inside a text slice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineRuleMatch {
    /// Index into the compiled inline rule list.
    pub rule_index: usize,
    /// Stable ID of the matching rule.
    pub rule_id: String,
    /// UTF-8 byte range of the full match (including delimiters) relative to the scanned slice.
    pub full_range: Range<usize>,
    /// UTF-8 byte range of the inner payload relative to the scanned slice.
    pub content_range: Range<usize>,
    /// Extracted inner display text (without custom delimiters).
    pub inner_text: String,
}

/// One matched custom block construct spanning one or more top-level CST blocks.
#[derive(Clone, Debug, PartialEq)]
pub struct CustomBlockMatch {
    /// Index into the compiled block rule list.
    pub rule_index: usize,
    /// Stable ID of the matching block rule.
    pub rule_id: String,
    /// Effective rule with any inline `{key=value}` overrides applied.
    pub effective_rule: CustomBlockRule,
    /// Inclusive starting top-level CST block index.
    pub start_block_index: usize,
    /// Inclusive ending top-level CST block index.
    pub end_block_index: usize,
    /// Full document byte range covered by this custom block.
    pub byte_range: Range<usize>,
    /// Optional block title parsed from the opening fence line.
    pub title: String,
    /// Clean body Markdown (excluding opening/closing fence lines).
    pub body: String,
    /// Column slices when `columns > 1` (single-element vec when single-column).
    pub column_slices: Vec<String>,
}
