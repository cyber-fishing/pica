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

    /// Stable kebab-case identifier used in TOML and CLI arguments.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Indigo => "indigo",
            Self::Amber => "amber",
            Self::Coral => "coral",
            Self::Violet => "violet",
            Self::Cyan => "cyan",
            Self::Graphite => "graphite",
        }
    }

    /// Parses a case-insensitive accent palette slug.
    #[must_use]
    pub fn from_slug(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "indigo" => Some(Self::Indigo),
            "amber" => Some(Self::Amber),
            "coral" => Some(Self::Coral),
            "violet" => Some(Self::Violet),
            "cyan" => Some(Self::Cyan),
            "graphite" => Some(Self::Graphite),
            _ => None,
        }
    }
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
    /// Highlight (`==text==`) inline override.
    #[serde(skip_serializing_if = "InlineStyleOverride::is_empty")]
    pub highlight: InlineStyleOverride,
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
            && self.highlight.is_empty()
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
        self.highlight.validate("styles.highlight")?;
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

impl SyntaxStylesSettings {
    /// Sets or clears one style field by dotted target & property name (e.g.
    /// `target = "strong"`, `property = "color"`, `value = Some("#e5a93c")`).
    ///
    /// Validates the resulting stylesheet atomically before mutating `self`.
    pub fn set_field(
        &mut self,
        target: &str,
        property: &str,
        value: Option<&str>,
    ) -> Result<(), String> {
        let mut candidate = self.clone();
        let target_norm = target.trim().to_ascii_lowercase().replace('-', "_");
        let prop_norm = property.trim().to_ascii_lowercase().replace('-', "_");
        let cleaned = value.map(str::trim).filter(|s| {
            !s.is_empty()
                && !s.eq_ignore_ascii_case("default")
                && !s.eq_ignore_ascii_case("none")
                && !s.eq_ignore_ascii_case("unset")
        });

        match target_norm.as_str() {
            "strong" => apply_inline_field(&mut candidate.strong, &prop_norm, cleaned)?,
            "emphasis" => apply_inline_field(&mut candidate.emphasis, &prop_norm, cleaned)?,
            "inline_code" => apply_inline_field(&mut candidate.inline_code, &prop_norm, cleaned)?,
            "link" => apply_inline_field(&mut candidate.link, &prop_norm, cleaned)?,
            "strikethrough" => {
                apply_inline_field(&mut candidate.strikethrough, &prop_norm, cleaned)?;
            }
            "highlight" => {
                apply_inline_field(&mut candidate.highlight, &prop_norm, cleaned)?;
            }
            "h1" => apply_block_field(&mut candidate.h1, &prop_norm, cleaned)?,
            "h2" => apply_block_field(&mut candidate.h2, &prop_norm, cleaned)?,
            "h3" => apply_block_field(&mut candidate.h3, &prop_norm, cleaned)?,
            "h4" => apply_block_field(&mut candidate.h4, &prop_norm, cleaned)?,
            "paragraph" => apply_block_field(&mut candidate.paragraph, &prop_norm, cleaned)?,
            "quote" => apply_block_field(&mut candidate.quote, &prop_norm, cleaned)?,
            "callout" => apply_block_field(&mut candidate.callout, &prop_norm, cleaned)?,
            "code_block" => apply_block_field(&mut candidate.code_block, &prop_norm, cleaned)?,
            "table" => apply_block_field(&mut candidate.table, &prop_norm, cleaned)?,
            "math_block" => apply_block_field(&mut candidate.math_block, &prop_norm, cleaned)?,
            "thematic_break" => {
                apply_block_field(&mut candidate.thematic_break, &prop_norm, cleaned)?;
            }
            other => {
                return Err(format!(
                    "unknown style target '{other}' (expected strong, emphasis, inline_code, link, strikethrough, h1..h4, paragraph, quote, callout, code_block, table, math_block, thematic_break)"
                ));
            }
        }
        candidate.validate().map_err(|err| err.to_string())?;
        *self = candidate;
        Ok(())
    }

    /// Resets one named syntax target back to theme defaults.
    pub fn reset_target(&mut self, target: &str) -> Result<(), String> {
        let target_norm = target.trim().to_ascii_lowercase().replace('-', "_");
        match target_norm.as_str() {
            "strong" => self.strong = InlineStyleOverride::default(),
            "emphasis" => self.emphasis = InlineStyleOverride::default(),
            "inline_code" => self.inline_code = InlineStyleOverride::default(),
            "link" => self.link = InlineStyleOverride::default(),
            "strikethrough" => self.strikethrough = InlineStyleOverride::default(),
            "highlight" => self.highlight = InlineStyleOverride::default(),
            "h1" => self.h1 = BlockStyleOverride::default(),
            "h2" => self.h2 = BlockStyleOverride::default(),
            "h3" => self.h3 = BlockStyleOverride::default(),
            "h4" => self.h4 = BlockStyleOverride::default(),
            "paragraph" => self.paragraph = BlockStyleOverride::default(),
            "quote" => self.quote = BlockStyleOverride::default(),
            "callout" => self.callout = BlockStyleOverride::default(),
            "code_block" => self.code_block = BlockStyleOverride::default(),
            "table" => self.table = BlockStyleOverride::default(),
            "math_block" => self.math_block = BlockStyleOverride::default(),
            "thematic_break" => self.thematic_break = BlockStyleOverride::default(),
            other => return Err(format!("unknown style target '{other}'")),
        }
        Ok(())
    }
}

fn parse_bool_str(raw: &str) -> Result<bool, String> {
    match raw.to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Ok(true),
        "false" | "0" | "no" | "off" => Ok(false),
        _ => Err(format!("expected boolean (true/false), got '{raw}'")),
    }
}

fn parse_f32_str(prop: &str, raw: &str) -> Result<f32, String> {
    raw.parse::<f32>()
        .map_err(|_| format!("{prop} must be a number, got '{raw}'"))
}

fn parse_u16_str(prop: &str, raw: &str) -> Result<u16, String> {
    raw.parse::<u16>()
        .map_err(|_| format!("{prop} must be an integer, got '{raw}'"))
}

fn apply_inline_field(
    ov: &mut InlineStyleOverride,
    prop: &str,
    val: Option<&str>,
) -> Result<(), String> {
    match prop {
        "color" => ov.color = val.map(str::to_owned),
        "background" | "bg" => ov.background = val.map(str::to_owned),
        "font_scale" | "scale" => {
            ov.font_scale = val.map(|s| parse_f32_str(prop, s)).transpose()?;
        }
        "weight" => ov.weight = val.map(|s| parse_u16_str(prop, s)).transpose()?,
        "italic" => ov.italic = val.map(parse_bool_str).transpose()?,
        "underline" => ov.underline = val.map(parse_bool_str).transpose()?,
        "radius" => ov.radius = val.map(|s| parse_f32_str(prop, s)).transpose()?,
        _ => {
            return Err(format!(
                "unknown inline style property '{prop}' (expected color, background, font_scale, weight, italic, underline, radius)"
            ));
        }
    }
    Ok(())
}

fn apply_block_field(
    ov: &mut BlockStyleOverride,
    prop: &str,
    val: Option<&str>,
) -> Result<(), String> {
    match prop {
        "color" => ov.color = val.map(str::to_owned),
        "background" | "bg" => ov.background = val.map(str::to_owned),
        "accent_color" | "accent" => ov.accent_color = val.map(str::to_owned),
        "font_scale" | "scale" => {
            ov.font_scale = val.map(|s| parse_f32_str(prop, s)).transpose()?;
        }
        "line_height" => ov.line_height = val.map(|s| parse_f32_str(prop, s)).transpose()?,
        "weight" => ov.weight = val.map(|s| parse_u16_str(prop, s)).transpose()?,
        "italic" => ov.italic = val.map(parse_bool_str).transpose()?,
        "margin_top" => ov.margin_top = val.map(|s| parse_f32_str(prop, s)).transpose()?,
        "margin_bottom" => ov.margin_bottom = val.map(|s| parse_f32_str(prop, s)).transpose()?,
        "padding_x" => ov.padding_x = val.map(|s| parse_f32_str(prop, s)).transpose()?,
        "padding_y" => ov.padding_y = val.map(|s| parse_f32_str(prop, s)).transpose()?,
        "border_left" => ov.border_left = val.map(|s| parse_f32_str(prop, s)).transpose()?,
        "border_bottom" => ov.border_bottom = val.map(|s| parse_f32_str(prop, s)).transpose()?,
        "radius" => ov.radius = val.map(|s| parse_f32_str(prop, s)).transpose()?,
        _ => {
            return Err(format!(
                "unknown block style property '{prop}' (expected color, background, accent_color, font_scale, line_height, weight, italic, margin_top, margin_bottom, padding_x, padding_y, border_left, border_bottom, radius)"
            ));
        }
    }
    Ok(())
}

/// Curated, non-green one-click document style presets shared by the Settings
/// Style Studio and the `pica style preset` CLI.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum StylePresetId {
    /// Clean cool-indigo workbench default with pure theme typography.
    #[default]
    Default,
    /// Structured engineering notes: indigo accent, amber bold, cyan inline code,
    /// crisp left-accented H1/H2 headers and framed quote/code surfaces.
    Technical,
    /// Quiet academic manuscript: monochrome graphite accent, editorial spacing,
    /// clean ruled H1/H2 headings and generously padded math blocks.
    Academic,
    /// Warm long-form reading: amber accent, coral bold, generous line rhythm,
    /// and softly tinted quote cards.
    WarmReading,
    /// High-clarity focus theme: violet accent, highlighted bold pills,
    /// card-framed H1/H2 landmarks and crisp code/table framing.
    FocusContrast,
}

impl StylePresetId {
    /// Every built-in style preset in display order.
    pub const ALL: [Self; 5] = [
        Self::Default,
        Self::Technical,
        Self::Academic,
        Self::WarmReading,
        Self::FocusContrast,
    ];

    /// Stable kebab-case identifier used in UI keys and CLI arguments.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Technical => "technical",
            Self::Academic => "academic",
            Self::WarmReading => "warm-reading",
            Self::FocusContrast => "focus-contrast",
        }
    }

    /// Parses a case-insensitive preset slug (accepting both `-` and `_`).
    #[must_use]
    pub fn from_slug(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().replace('_', "-").as_str() {
            "default" | "reset" => Some(Self::Default),
            "technical" | "tech" | "engineering" => Some(Self::Technical),
            "academic" | "paper" => Some(Self::Academic),
            "warm-reading" | "warm" | "reading" => Some(Self::WarmReading),
            "focus-contrast" | "focus" | "contrast" => Some(Self::FocusContrast),
            _ => None,
        }
    }

    /// The coordinated non-green workbench accent palette for this preset.
    #[must_use]
    pub const fn accent(self) -> AccentPalette {
        match self {
            Self::Default | Self::Technical => AccentPalette::Indigo,
            Self::Academic => AccentPalette::Graphite,
            Self::WarmReading => AccentPalette::Amber,
            Self::FocusContrast => AccentPalette::Violet,
        }
    }

    /// The tuned `(line_height, paragraph_spacing)` rhythm for this preset.
    #[must_use]
    pub const fn typography_rhythm(self) -> (f32, f32) {
        match self {
            Self::Default => (1.6, 6.0),
            Self::Technical => (1.62, 7.0),
            Self::Academic => (1.72, 8.0),
            Self::WarmReading => (1.78, 10.0),
            Self::FocusContrast => (1.65, 8.0),
        }
    }

    /// Builds the declarative `[styles]` overrides for this preset.
    #[must_use]
    pub fn syntax_styles(self) -> SyntaxStylesSettings {
        let mut s = SyntaxStylesSettings::default();
        match self {
            Self::Default => {}
            Self::Technical => {
                s.strong = InlineStyleOverride {
                    color: Some("amber".to_owned()),
                    weight: Some(680),
                    ..InlineStyleOverride::default()
                };
                s.inline_code = InlineStyleOverride {
                    color: Some("cyan".to_owned()),
                    background: Some("indigo".to_owned()),
                    radius: Some(4.0),
                    ..InlineStyleOverride::default()
                };
                s.link = InlineStyleOverride {
                    color: Some("indigo".to_owned()),
                    underline: Some(true),
                    ..InlineStyleOverride::default()
                };
                s.h1 = BlockStyleOverride {
                    accent_color: Some("indigo".to_owned()),
                    border_left: Some(3.0),
                    border_bottom: Some(1.0),
                    padding_x: Some(10.0),
                    margin_top: Some(26.0),
                    margin_bottom: Some(10.0),
                    ..BlockStyleOverride::default()
                };
                s.h2 = BlockStyleOverride {
                    accent_color: Some("indigo".to_owned()),
                    border_left: Some(2.0),
                    padding_x: Some(8.0),
                    margin_top: Some(20.0),
                    margin_bottom: Some(8.0),
                    ..BlockStyleOverride::default()
                };
                s.quote = BlockStyleOverride {
                    accent_color: Some("cyan".to_owned()),
                    border_left: Some(3.0),
                    padding_x: Some(16.0),
                    padding_y: Some(10.0),
                    radius: Some(6.0),
                    ..BlockStyleOverride::default()
                };
                s.code_block = BlockStyleOverride {
                    accent_color: Some("indigo".to_owned()),
                    padding_x: Some(16.0),
                    padding_y: Some(12.0),
                    radius: Some(8.0),
                    ..BlockStyleOverride::default()
                };
            }
            Self::Academic => {
                s.strong = InlineStyleOverride {
                    color: Some("ink".to_owned()),
                    weight: Some(700),
                    ..InlineStyleOverride::default()
                };
                s.emphasis = InlineStyleOverride {
                    color: Some("muted".to_owned()),
                    italic: Some(true),
                    ..InlineStyleOverride::default()
                };
                s.link = InlineStyleOverride {
                    color: Some("indigo".to_owned()),
                    underline: Some(true),
                    ..InlineStyleOverride::default()
                };
                s.h1 = BlockStyleOverride {
                    font_scale: Some(1.75),
                    weight: Some(650),
                    border_bottom: Some(1.0),
                    margin_top: Some(28.0),
                    margin_bottom: Some(12.0),
                    ..BlockStyleOverride::default()
                };
                s.h2 = BlockStyleOverride {
                    font_scale: Some(1.42),
                    weight: Some(620),
                    border_bottom: Some(1.0),
                    margin_top: Some(22.0),
                    margin_bottom: Some(8.0),
                    ..BlockStyleOverride::default()
                };
                s.quote = BlockStyleOverride {
                    italic: Some(true),
                    border_left: Some(2.0),
                    padding_x: Some(18.0),
                    padding_y: Some(8.0),
                    radius: Some(4.0),
                    ..BlockStyleOverride::default()
                };
                s.math_block = BlockStyleOverride {
                    padding_x: Some(16.0),
                    padding_y: Some(12.0),
                    margin_top: Some(10.0),
                    margin_bottom: Some(12.0),
                    radius: Some(6.0),
                    ..BlockStyleOverride::default()
                };
            }
            Self::WarmReading => {
                s.strong = InlineStyleOverride {
                    color: Some("coral".to_owned()),
                    weight: Some(660),
                    ..InlineStyleOverride::default()
                };
                s.emphasis = InlineStyleOverride {
                    color: Some("amber".to_owned()),
                    italic: Some(true),
                    ..InlineStyleOverride::default()
                };
                s.inline_code = InlineStyleOverride {
                    color: Some("coral".to_owned()),
                    radius: Some(4.0),
                    ..InlineStyleOverride::default()
                };
                s.link = InlineStyleOverride {
                    color: Some("amber".to_owned()),
                    underline: Some(true),
                    ..InlineStyleOverride::default()
                };
                s.h1 = BlockStyleOverride {
                    color: Some("amber".to_owned()),
                    font_scale: Some(1.85),
                    margin_top: Some(28.0),
                    margin_bottom: Some(12.0),
                    ..BlockStyleOverride::default()
                };
                s.h2 = BlockStyleOverride {
                    color: Some("coral".to_owned()),
                    font_scale: Some(1.45),
                    margin_top: Some(22.0),
                    margin_bottom: Some(8.0),
                    ..BlockStyleOverride::default()
                };
                s.quote = BlockStyleOverride {
                    accent_color: Some("amber".to_owned()),
                    background: Some("amber".to_owned()),
                    border_left: Some(3.0),
                    padding_x: Some(16.0),
                    padding_y: Some(10.0),
                    radius: Some(8.0),
                    ..BlockStyleOverride::default()
                };
                s.code_block = BlockStyleOverride {
                    accent_color: Some("amber".to_owned()),
                    radius: Some(8.0),
                    padding_x: Some(16.0),
                    padding_y: Some(12.0),
                    ..BlockStyleOverride::default()
                };
            }
            Self::FocusContrast => {
                s.strong = InlineStyleOverride {
                    color: Some("amber".to_owned()),
                    background: Some("amber".to_owned()),
                    weight: Some(700),
                    radius: Some(4.0),
                    ..InlineStyleOverride::default()
                };
                s.inline_code = InlineStyleOverride {
                    color: Some("cyan".to_owned()),
                    background: Some("cyan".to_owned()),
                    radius: Some(4.0),
                    ..InlineStyleOverride::default()
                };
                s.link = InlineStyleOverride {
                    color: Some("violet".to_owned()),
                    underline: Some(true),
                    ..InlineStyleOverride::default()
                };
                s.h1 = BlockStyleOverride {
                    color: Some("violet".to_owned()),
                    background: Some("violet".to_owned()),
                    accent_color: Some("violet".to_owned()),
                    border_left: Some(4.0),
                    padding_x: Some(12.0),
                    padding_y: Some(6.0),
                    radius: Some(6.0),
                    margin_top: Some(26.0),
                    margin_bottom: Some(10.0),
                    ..BlockStyleOverride::default()
                };
                s.h2 = BlockStyleOverride {
                    color: Some("cyan".to_owned()),
                    accent_color: Some("cyan".to_owned()),
                    border_left: Some(3.0),
                    padding_x: Some(10.0),
                    padding_y: Some(4.0),
                    radius: Some(4.0),
                    margin_top: Some(20.0),
                    margin_bottom: Some(8.0),
                    ..BlockStyleOverride::default()
                };
                s.quote = BlockStyleOverride {
                    accent_color: Some("violet".to_owned()),
                    background: Some("violet".to_owned()),
                    border_left: Some(4.0),
                    padding_x: Some(16.0),
                    padding_y: Some(10.0),
                    radius: Some(6.0),
                    ..BlockStyleOverride::default()
                };
                s.code_block = BlockStyleOverride {
                    accent_color: Some("violet".to_owned()),
                    padding_x: Some(16.0),
                    padding_y: Some(12.0),
                    radius: Some(8.0),
                    ..BlockStyleOverride::default()
                };
                s.table = BlockStyleOverride {
                    accent_color: Some("violet".to_owned()),
                    radius: Some(8.0),
                    ..BlockStyleOverride::default()
                };
            }
        }
        s
    }

    /// Applies this preset's accent palette, syntax styles, and rhythm onto `settings`.
    pub fn apply_to(self, settings: &mut crate::Settings) {
        let (lh, para) = self.typography_rhythm();
        settings.appearance.accent = self.accent();
        settings.styles = self.syntax_styles();
        settings.typography.line_height = lh;
        settings.typography.paragraph_spacing = para;
    }

    /// Whether `settings` currently matches this preset's accent and syntax styles.
    #[must_use]
    pub fn matches_settings(self, settings: &crate::Settings) -> bool {
        settings.appearance.accent == self.accent() && settings.styles == self.syntax_styles()
    }
}

/// Portable TOML snippet for exporting or importing `[styles]` (plus optional
/// workbench accent) from the Syntax Block Style Studio.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StyleSnippet {
    /// Optional workbench accent palette paired with the style overrides.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accent: Option<AccentPalette>,
    /// Declarative per-syntax inline and block overrides.
    #[serde(skip_serializing_if = "SyntaxStylesSettings::is_empty")]
    pub styles: SyntaxStylesSettings,
}

impl StyleSnippet {
    /// Builds an exportable snippet from a [`crate::Settings`] snapshot.
    #[must_use]
    pub fn from_settings(settings: &crate::Settings) -> Self {
        Self {
            accent: Some(settings.appearance.accent),
            styles: settings.styles.clone(),
        }
    }

    /// Validates and serializes this snippet as pretty TOML.
    pub fn to_toml(&self) -> Result<String, SettingsError> {
        self.styles.validate()?;
        Ok(toml::to_string_pretty(self)?)
    }

    /// Parses and validates a TOML style snippet.
    ///
    /// Accepts either a full `StyleSnippet` (`accent = ...`, `[styles.*]`) or a
    /// bare `SyntaxStylesSettings` table (`[strong]`, `[h1]`, ...).
    pub fn from_toml(raw: &str) -> Result<Self, SettingsError> {
        let trimmed = raw.trim();
        let parsed: Self = match toml::from_str::<Self>(trimmed) {
            Ok(snippet) => snippet,
            Err(first_err) => {
                let styles: SyntaxStylesSettings =
                    toml::from_str(trimmed).map_err(|_| first_err)?;
                Self {
                    accent: None,
                    styles,
                }
            }
        };
        parsed.styles.validate()?;
        Ok(parsed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Settings;

    #[test]
    fn all_builtin_style_presets_validate_round_trip_and_contain_no_green() {
        for preset in StylePresetId::ALL {
            assert_eq!(StylePresetId::from_slug(preset.slug()), Some(preset));
            let mut settings = Settings::default();
            preset.apply_to(&mut settings);
            assert!(
                settings.validate().is_ok(),
                "preset {} must validate cleanly",
                preset.slug()
            );
            assert!(preset.matches_settings(&settings));
            let toml = settings.to_toml().expect("serialize preset");
            assert!(
                !toml.to_ascii_lowercase().contains("green"),
                "preset {} must not use green tokens",
                preset.slug()
            );
            let round = Settings::from_toml(&toml).expect("parse preset");
            assert_eq!(round, settings);
        }
    }

    #[test]
    fn style_snippet_and_set_field_validate_atomically() {
        let mut settings = Settings::default();
        StylePresetId::Technical.apply_to(&mut settings);
        let snippet = StyleSnippet::from_settings(&settings);
        let toml = snippet.to_toml().expect("serialize snippet");
        assert_eq!(
            StyleSnippet::from_toml(&toml).expect("parse snippet"),
            snippet
        );

        // Bare `[strong]` table also imports cleanly.
        let bare = StyleSnippet::from_toml("[strong]\ncolor = \"#e5a93c\"\nweight = 700\n")
            .expect("parse bare style table");
        assert_eq!(bare.accent, None);
        assert_eq!(bare.styles.strong.color.as_deref(), Some("#e5a93c"));
        assert_eq!(bare.styles.strong.weight, Some(700));

        // Atomic set_field: valid update succeeds; invalid update rejects without partial state.
        let mut styles = SyntaxStylesSettings::default();
        styles
            .set_field("strong", "color", Some("#E5A93C"))
            .expect("hex color");
        assert_eq!(styles.strong.color.as_deref(), Some("#E5A93C"));
        assert!(
            styles
                .set_field("strong", "color", Some("not-a-color"))
                .is_err()
        );
        assert_eq!(styles.strong.color.as_deref(), Some("#E5A93C"));
        styles
            .set_field("h1", "border-left", Some("3.0"))
            .expect("block border_left");
        assert_eq!(styles.h1.border_left, Some(3.0));
        styles.reset_target("h1").expect("reset h1");
        assert!(styles.h1.is_empty());
    }
}
