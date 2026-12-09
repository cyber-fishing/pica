//! Declarative Markdown syntax block and inline style overrides persisted under
//! `[styles]` in `settings.toml`, plus built-in workbench accent palettes.
//!
//! Every optional field defaults to `None` (inherit the active theme's computed
//! value), so existing configs remain compact and forward-compatible while power
//! users and the Settings UI can customize every syntax element down to exact
//! colors, typography scale, line height, margins, padding, borders, and radius.

use serde::{Deserialize, Serialize};

use crate::{SettingsError, SettingsSectionModel};

/// Minimum allowed font scale multiplier for inline syntax elements.
pub const INLINE_FONT_SCALE_MIN: f32 = 0.75;
/// Maximum allowed font scale multiplier for inline syntax elements.
pub const INLINE_FONT_SCALE_MAX: f32 = 1.25;
/// Minimum allowed font scale multiplier for block syntax elements.
pub const BLOCK_FONT_SCALE_MIN: f32 = 0.75;
/// Maximum allowed font scale multiplier for block syntax elements.
pub const BLOCK_FONT_SCALE_MAX: f32 = 2.50;
/// Minimum allowed block line-height multiplier.
pub const BLOCK_LINE_HEIGHT_MIN: f32 = 1.15;
/// Maximum allowed block line-height multiplier.
pub const BLOCK_LINE_HEIGHT_MAX: f32 = 2.20;
/// Minimum allowed CSS-like font weight (`300` Light).
pub const FONT_WEIGHT_MIN: u16 = 300;
/// Maximum allowed CSS-like font weight (`800` ExtraBold).
pub const FONT_WEIGHT_MAX: u16 = 800;
/// Maximum allowed vertical outer margin for a syntax block in logical pixels.
pub const BLOCK_MARGIN_MAX: f32 = 48.0;
/// Maximum allowed horizontal inner padding for a syntax block in logical pixels.
pub const BLOCK_PADDING_X_MAX: f32 = 36.0;
/// Maximum allowed vertical inner padding for a syntax block in logical pixels.
pub const BLOCK_PADDING_Y_MAX: f32 = 28.0;
/// Maximum allowed left accent bar thickness in logical pixels.
pub const BLOCK_BORDER_LEFT_MAX: f32 = 6.0;
/// Maximum allowed bottom divider thickness in logical pixels.
pub const BLOCK_BORDER_BOTTOM_MAX: f32 = 3.0;
/// Maximum allowed block corner radius in logical pixels.
pub const BLOCK_RADIUS_MAX: f32 = 16.0;
/// Maximum allowed inline corner radius in logical pixels.
pub const INLINE_RADIUS_MAX: f32 = 8.0;

/// Built-in non-green workbench accent palette choices.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AccentPalette {
    /// Cool sapphire-indigo accent (default).
    #[default]
    Indigo,
    /// Warm editorial amber / gold accent.
    Amber,
    /// Warm terracotta-coral accent.
    Coral,
    /// Refined amethyst-violet accent.
    Violet,
    /// Crisp ocean-cerulean cyan accent.
    Cyan,
    /// Restrained monochrome slate-graphite accent.
    Graphite,
}

impl AccentPalette {
    /// Every built-in accent palette in display order.
    pub const ALL: [Self; 6] = [
        Self::Indigo,
        Self::Amber,
        Self::Coral,
        Self::Violet,
        Self::Cyan,
        Self::Graphite,
    ];
}

/// Supported semantic color token names accepted anywhere a custom color string
/// is allowed (in addition to `#RGB` / `#RRGGBB` hex colors).
pub const SEMANTIC_COLOR_TOKENS: [&str; 9] = [
    "accent", "ink", "muted", "indigo", "amber", "coral", "violet", "cyan", "rose",
];

/// Returns whether `raw` is a valid semantic token name or `#RGB` / `#RRGGBB` hex color.
#[must_use]
pub fn is_valid_color_spec(raw: &str) -> bool {
    let s = raw.trim();
    if s.is_empty() || s.len() > 24 {
        return false;
    }
    if SEMANTIC_COLOR_TOKENS
        .iter()
        .any(|token| token.eq_ignore_ascii_case(s))
    {
        return true;
    }
    if let Some(hex) = s.strip_prefix('#') {
        return matches!(hex.len(), 3 | 6) && hex.bytes().all(|b| b.is_ascii_hexdigit());
    }
    false
}

/// Optional style overrides for an inline Markdown syntax construct
/// (`strong`, `emphasis`, `inline_code`, `link`, `strikethrough`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct InlineStyleOverride {
    /// Foreground color (`#RRGGBB`, `#RGB`, or semantic token such as `"amber"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// Optional soft background pill color (`#RRGGBB`, `#RGB`, or semantic token).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
    /// Relative font size multiplier (`0.75..=1.25`) over the enclosing block's size.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_scale: Option<f32>,
    /// Explicit font weight (`300..=800`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weight: Option<u16>,
    /// Explicit italic override.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub italic: Option<bool>,
    /// Explicit underline override.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub underline: Option<bool>,
    /// Corner radius (`0.0..=8.0`) when `background` is set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub radius: Option<f32>,
}

impl InlineStyleOverride {
    /// Whether every override field is `None`.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.color.is_none()
            && self.background.is_none()
            && self.font_scale.is_none()
            && self.weight.is_none()
            && self.italic.is_none()
            && self.underline.is_none()
            && self.radius.is_none()
    }

    fn validate(&self, field_prefix: &'static str) -> Result<(), SettingsError> {
        if let Some(color) = &self.color
            && !is_valid_color_spec(color)
        {
            return Err(SettingsError::InvalidValue {
                field: field_prefix,
                reason: "color must be #RGB, #RRGGBB, or a semantic token (accent, ink, muted, indigo, amber, coral, violet, cyan, rose)",
            });
        }
        if let Some(bg) = &self.background
            && !is_valid_color_spec(bg)
        {
            return Err(SettingsError::InvalidValue {
                field: field_prefix,
                reason: "background must be #RGB, #RRGGBB, or a semantic token",
            });
        }
        if let Some(scale) = self.font_scale {
            validate_range(
                field_prefix,
                scale,
                INLINE_FONT_SCALE_MIN,
                INLINE_FONT_SCALE_MAX,
            )?;
        }
        if let Some(weight) = self.weight
            && !(FONT_WEIGHT_MIN..=FONT_WEIGHT_MAX).contains(&weight)
        {
            return Err(SettingsError::InvalidValue {
                field: field_prefix,
                reason: "weight must be in 300..=800",
            });
        }
        if let Some(radius) = self.radius {
            validate_range(field_prefix, radius, 0.0, INLINE_RADIUS_MAX)?;
        }
        Ok(())
    }
}

/// Optional style overrides for a block-level Markdown syntax construct
/// (`h1`..`h4`, `paragraph`, `quote`, `callout`, `code_block`, `table`,
/// `math_block`, `thematic_break`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BlockStyleOverride {
    /// Foreground text color (`#RRGGBB`, `#RGB`, or semantic token).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// Block surface fill color (`#RRGGBB`, `#RGB`, or semantic token).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
    /// Left bar / bottom rule / divider accent color.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accent_color: Option<String>,
    /// Font size multiplier (`0.75..=2.50`) relative to body `typography.font_size`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_scale: Option<f32>,
    /// Line-height multiplier (`1.15..=2.20`) relative to the resolved block font size.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line_height: Option<f32>,
    /// Explicit font weight (`300..=800`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weight: Option<u16>,
    /// Explicit italic override.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub italic: Option<bool>,
    /// Extra outer space above this block (`0.0..=48.0`, suppressed on first block).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub margin_top: Option<f32>,
    /// Outer space below this block (`0.0..=48.0`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub margin_bottom: Option<f32>,
    /// Horizontal inner padding (`0.0..=36.0`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub padding_x: Option<f32>,
    /// Vertical inner padding (`0.0..=28.0`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub padding_y: Option<f32>,
    /// Left border / accent bar width (`0.0..=6.0`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub border_left: Option<f32>,
    /// Bottom rule thickness (`0.0..=3.0`, e.g. heading underlines).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub border_bottom: Option<f32>,
    /// Corner radius (`0.0..=16.0`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub radius: Option<f32>,
}

impl BlockStyleOverride {
    /// Whether every override field is `None`.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.color.is_none()
            && self.background.is_none()
            && self.accent_color.is_none()
            && self.font_scale.is_none()
            && self.line_height.is_none()
            && self.weight.is_none()
            && self.italic.is_none()
            && self.margin_top.is_none()
            && self.margin_bottom.is_none()
            && self.padding_x.is_none()
            && self.padding_y.is_none()
            && self.border_left.is_none()
            && self.border_bottom.is_none()
            && self.radius.is_none()
    }

    fn validate(&self, field_prefix: &'static str) -> Result<(), SettingsError> {
        for color in [&self.color, &self.background, &self.accent_color]
            .into_iter()
            .flatten()
        {
            if !is_valid_color_spec(color) {
                return Err(SettingsError::InvalidValue {
                    field: field_prefix,
                    reason: "color must be #RGB, #RRGGBB, or a semantic token (accent, ink, muted, indigo, amber, coral, violet, cyan, rose)",
                });
            }
        }
        if let Some(scale) = self.font_scale {
            validate_range(
                field_prefix,
                scale,
                BLOCK_FONT_SCALE_MIN,
                BLOCK_FONT_SCALE_MAX,
            )?;
        }
        if let Some(lh) = self.line_height {
            validate_range(
                field_prefix,
                lh,
                BLOCK_LINE_HEIGHT_MIN,
                BLOCK_LINE_HEIGHT_MAX,
            )?;
        }
        if let Some(weight) = self.weight
            && !(FONT_WEIGHT_MIN..=FONT_WEIGHT_MAX).contains(&weight)
        {
            return Err(SettingsError::InvalidValue {
                field: field_prefix,
                reason: "weight must be in 300..=800",
            });
        }
        if let Some(mt) = self.margin_top {
            validate_range(field_prefix, mt, 0.0, BLOCK_MARGIN_MAX)?;
        }
        if let Some(mb) = self.margin_bottom {
            validate_range(field_prefix, mb, 0.0, BLOCK_MARGIN_MAX)?;
        }
        if let Some(px) = self.padding_x {
            validate_range(field_prefix, px, 0.0, BLOCK_PADDING_X_MAX)?;
        }
        if let Some(py) = self.padding_y {
            validate_range(field_prefix, py, 0.0, BLOCK_PADDING_Y_MAX)?;
        }
        if let Some(bl) = self.border_left {
            validate_range(field_prefix, bl, 0.0, BLOCK_BORDER_LEFT_MAX)?;
        }
        if let Some(bb) = self.border_bottom {
            validate_range(field_prefix, bb, 0.0, BLOCK_BORDER_BOTTOM_MAX)?;
        }
        if let Some(r) = self.radius {
            validate_range(field_prefix, r, 0.0, BLOCK_RADIUS_MAX)?;
        }
        Ok(())
    }
}

fn validate_range(
    field: &'static str,
    value: f32,
    min: f32,
    max: f32,
) -> Result<(), SettingsError> {
    if !value.is_finite() || value < min || value > max {
        return Err(SettingsError::OutOfRange {
            field,
            value,
            min,
            max,
        });
    }
    Ok(())
}

/// Complete customizable style sheet for Markdown inline & block syntax elements,
/// persisted under `[styles]` in `settings.toml`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SyntaxStylesSettings {
    /// Bold (`**strong**`) inline override.
    #[serde(skip_serializing_if = "InlineStyleOverride::is_empty")]
    pub strong: InlineStyleOverride,
    /// Italic (`*emphasis*`) inline override.
    #[serde(skip_serializing_if = "InlineStyleOverride::is_empty")]
    pub emphasis: InlineStyleOverride,
    /// Inline code (`` `code` ``) override.
    #[serde(skip_serializing_if = "InlineStyleOverride::is_empty")]
    pub inline_code: InlineStyleOverride,
    /// Link (`[text](url)`) inline override.
    #[serde(skip_serializing_if = "InlineStyleOverride::is_empty")]
    pub link: InlineStyleOverride,
    /// Strikethrough (`~~text~~`) inline override.
    #[serde(skip_serializing_if = "InlineStyleOverride::is_empty")]
    pub strikethrough: InlineStyleOverride,
    /// Level-1 heading (`# ...`) block override.
    #[serde(skip_serializing_if = "BlockStyleOverride::is_empty")]
    pub h1: BlockStyleOverride,
    /// Level-2 heading (`## ...`) block override.
    #[serde(skip_serializing_if = "BlockStyleOverride::is_empty")]
    pub h2: BlockStyleOverride,
    /// Level-3 heading (`### ...`) block override.
    #[serde(skip_serializing_if = "BlockStyleOverride::is_empty")]
    pub h3: BlockStyleOverride,
    /// Level-4+ heading (`#### ...`) block override.
    #[serde(skip_serializing_if = "BlockStyleOverride::is_empty")]
    pub h4: BlockStyleOverride,
    /// Body paragraph block override.
    #[serde(skip_serializing_if = "BlockStyleOverride::is_empty")]
    pub paragraph: BlockStyleOverride,
    /// Blockquote (`> ...`) container override.
    #[serde(skip_serializing_if = "BlockStyleOverride::is_empty")]
    pub quote: BlockStyleOverride,
    /// Callout (`> [!NOTE] ...`) container override.
    #[serde(skip_serializing_if = "BlockStyleOverride::is_empty")]
    pub callout: BlockStyleOverride,
    /// Fenced code block (` ``` `) override.
    #[serde(skip_serializing_if = "BlockStyleOverride::is_empty")]
    pub code_block: BlockStyleOverride,
    /// 2D GFM table block override.
    #[serde(skip_serializing_if = "BlockStyleOverride::is_empty")]
    pub table: BlockStyleOverride,
    /// Display math block (`$$ ... $$`) override.
    #[serde(skip_serializing_if = "BlockStyleOverride::is_empty")]
    pub math_block: BlockStyleOverride,
    /// Thematic break (`---`) block override.
    #[serde(skip_serializing_if = "BlockStyleOverride::is_empty")]
    pub thematic_break: BlockStyleOverride,
}

impl SyntaxStylesSettings {
    /// Whether all inline and block overrides are empty (pure theme defaults).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.strong.is_empty()
            && self.emphasis.is_empty()
            && self.inline_code.is_empty()
            && self.link.is_empty()
            && self.strikethrough.is_empty()
            && self.h1.is_empty()
            && self.h2.is_empty()
            && self.h3.is_empty()
            && self.h4.is_empty()
            && self.paragraph.is_empty()
            && self.quote.is_empty()
            && self.callout.is_empty()
            && self.code_block.is_empty()
            && self.table.is_empty()
            && self.math_block.is_empty()
            && self.thematic_break.is_empty()
    }
}

impl SettingsSectionModel for SyntaxStylesSettings {
    const KEY: &'static str = "styles";

    fn validate(&self) -> Result<(), SettingsError> {
        self.strong.validate("styles.strong")?;
        self.emphasis.validate("styles.emphasis")?;
        self.inline_code.validate("styles.inline_code")?;
        self.link.validate("styles.link")?;
        self.strikethrough.validate("styles.strikethrough")?;
        self.h1.validate("styles.h1")?;
        self.h2.validate("styles.h2")?;
        self.h3.validate("styles.h3")?;
        self.h4.validate("styles.h4")?;
        self.paragraph.validate("styles.paragraph")?;
        self.quote.validate("styles.quote")?;
        self.callout.validate("styles.callout")?;
        self.code_block.validate("styles.code_block")?;
        self.table.validate("styles.table")?;
        self.math_block.validate("styles.math_block")?;
        self.thematic_break.validate("styles.thematic_break")?;
        Ok(())
    }
}
