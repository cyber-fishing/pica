//! Declarative Markdown syntax block and inline style overrides persisted under
//! `[styles]` in `settings.toml`, plus built-in workbench accent palettes.
//!
//! Every optional field defaults to `None` (inherit the active theme's computed
//! value), so existing configs remain compact and forward-compatible while power
//! users and the Settings UI can customize every syntax element down to exact
//! colors, typography scale, line height, margins, padding, borders, and radius.

pub use pica_markdown::custom_syntax::{
    SEMANTIC_COLOR_TOKENS, is_valid_color_token as is_valid_color_spec,
};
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
        let norm = raw.trim();
        Self::ALL
            .into_iter()
            .find(|p| p.slug().eq_ignore_ascii_case(norm))
    }
}

/// Optional style overrides for an inline Markdown syntax construct
/// (`strong`, `emphasis`, `inline_code`, `link`, `strikethrough`, `highlight`).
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
        *self == Self::default()
    }

    fn validate(&self, field_prefix: &'static str) -> Result<(), SettingsError> {
        validate_override(
            field_prefix,
            &[&self.color, &self.background],
            self.weight,
            &[
                (
                    self.font_scale,
                    INLINE_FONT_SCALE_MIN,
                    INLINE_FONT_SCALE_MAX,
                ),
                (self.radius, 0.0, INLINE_RADIUS_MAX),
            ],
        )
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
        *self == Self::default()
    }

    fn validate(&self, field_prefix: &'static str) -> Result<(), SettingsError> {
        validate_override(
            field_prefix,
            &[&self.color, &self.background, &self.accent_color],
            self.weight,
            &[
                (self.font_scale, BLOCK_FONT_SCALE_MIN, BLOCK_FONT_SCALE_MAX),
                (
                    self.line_height,
                    BLOCK_LINE_HEIGHT_MIN,
                    BLOCK_LINE_HEIGHT_MAX,
                ),
                (self.margin_top, 0.0, BLOCK_MARGIN_MAX),
                (self.margin_bottom, 0.0, BLOCK_MARGIN_MAX),
                (self.padding_x, 0.0, BLOCK_PADDING_X_MAX),
                (self.padding_y, 0.0, BLOCK_PADDING_Y_MAX),
                (self.border_left, 0.0, BLOCK_BORDER_LEFT_MAX),
                (self.border_bottom, 0.0, BLOCK_BORDER_BOTTOM_MAX),
                (self.radius, 0.0, BLOCK_RADIUS_MAX),
            ],
        )
    }
}

fn validate_override(
    field: &'static str,
    colors: &[&Option<String>],
    weight: Option<u16>,
    ranges: &[(Option<f32>, f32, f32)],
) -> Result<(), SettingsError> {
    if colors
        .iter()
        .filter_map(|opt| opt.as_deref())
        .any(|c| !is_valid_color_spec(c))
    {
        return Err(SettingsError::InvalidValue {
            field,
            reason: "color must be #RGB, #RRGGBB, or a semantic token (accent, ink, muted, indigo, amber, coral, violet, cyan, rose)",
        });
    }
    if weight.is_some_and(|w| !(FONT_WEIGHT_MIN..=FONT_WEIGHT_MAX).contains(&w)) {
        return Err(SettingsError::InvalidValue {
            field,
            reason: "weight must be in 300..=800",
        });
    }
    for &(opt, min, max) in ranges {
        if let Some(value) = opt
            && (!value.is_finite() || value < min || value > max)
        {
            return Err(SettingsError::OutOfRange {
                field,
                value,
                min,
                max,
            });
        }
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

/// Central table of all 17 syntax style targets so `is_empty`, `validate`,
/// `set_field`, and `reset_target` never repeat the field list.
macro_rules! for_style_targets {
    ($cb:ident) => {
        $cb!(
            inline: [strong, emphasis, inline_code, link, strikethrough, highlight],
            block: [
                h1, h2, h3, h4, paragraph, quote, callout, code_block, table, math_block,
                thematic_break
            ]
        );
    };
}

macro_rules! impl_syntax_styles_ops {
    (inline: [$($in_f:ident),*], block: [$($bl_f:ident),*]) => {
        impl SyntaxStylesSettings {
            /// Whether all inline and block overrides are empty (pure theme defaults).
            #[must_use]
            pub fn is_empty(&self) -> bool {
                $(self.$in_f.is_empty() &&)* $(self.$bl_f.is_empty() &&)* true
            }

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
                    $(stringify!($in_f) => apply_inline_field(&mut candidate.$in_f, &prop_norm, cleaned)?,)*
                    $(stringify!($bl_f) => apply_block_field(&mut candidate.$bl_f, &prop_norm, cleaned)?,)*
                    other => {
                        return Err(format!(
                            "unknown style target '{other}' (expected strong, emphasis, inline_code, link, strikethrough, highlight, h1..h4, paragraph, quote, callout, code_block, table, math_block, thematic_break)"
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
                    $(stringify!($in_f) => self.$in_f = InlineStyleOverride::default(),)*
                    $(stringify!($bl_f) => self.$bl_f = BlockStyleOverride::default(),)*
                    other => return Err(format!("unknown style target '{other}'")),
                }
                Ok(())
            }
        }

        impl SettingsSectionModel for SyntaxStylesSettings {
            const KEY: &'static str = "styles";

            fn validate(&self) -> Result<(), SettingsError> {
                $(self.$in_f.validate(concat!("styles.", stringify!($in_f)))?;)*
                $(self.$bl_f.validate(concat!("styles.", stringify!($bl_f)))?;)*
                Ok(())
            }
        }
    };
}

for_style_targets!(impl_syntax_styles_ops);

fn parse_bool_str(raw: &str) -> Result<bool, String> {
    match raw.to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Ok(true),
        "false" | "0" | "no" | "off" => Ok(false),
        _ => Err(format!("expected boolean (true/false), got '{raw}'")),
    }
}

fn parse_opt<T: std::str::FromStr>(
    val: Option<&str>,
    prop: &str,
    kind: &str,
) -> Result<Option<T>, String> {
    val.map(|s| {
        s.parse::<T>()
            .map_err(|_| format!("{prop} must be {kind}, got '{s}'"))
    })
    .transpose()
}

fn apply_inline_field(
    ov: &mut InlineStyleOverride,
    prop: &str,
    val: Option<&str>,
) -> Result<(), String> {
    match prop {
        "color" => ov.color = val.map(str::to_owned),
        "background" | "bg" => ov.background = val.map(str::to_owned),
        "font_scale" | "scale" => ov.font_scale = parse_opt(val, prop, "a number")?,
        "weight" => ov.weight = parse_opt(val, prop, "an integer")?,
        "italic" => ov.italic = val.map(parse_bool_str).transpose()?,
        "underline" => ov.underline = val.map(parse_bool_str).transpose()?,
        "radius" => ov.radius = parse_opt(val, prop, "a number")?,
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
        "font_scale" | "scale" => ov.font_scale = parse_opt(val, prop, "a number")?,
        "line_height" => ov.line_height = parse_opt(val, prop, "a number")?,
        "weight" => ov.weight = parse_opt(val, prop, "an integer")?,
        "italic" => ov.italic = val.map(parse_bool_str).transpose()?,
        "margin_top" => ov.margin_top = parse_opt(val, prop, "a number")?,
        "margin_bottom" => ov.margin_bottom = parse_opt(val, prop, "a number")?,
        "padding_x" => ov.padding_x = parse_opt(val, prop, "a number")?,
        "padding_y" => ov.padding_y = parse_opt(val, prop, "a number")?,
        "border_left" => ov.border_left = parse_opt(val, prop, "a number")?,
        "border_bottom" => ov.border_bottom = parse_opt(val, prop, "a number")?,
        "radius" => ov.radius = parse_opt(val, prop, "a number")?,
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

macro_rules! preset_field_val {
    (color, $v:expr) => {
        Some($v.to_owned())
    };
    (background, $v:expr) => {
        Some($v.to_owned())
    };
    (accent_color, $v:expr) => {
        Some($v.to_owned())
    };
    ($other:ident, $v:expr) => {
        Some($v)
    };
}

macro_rules! preset_styles {
    (
        $(inline $in_target:ident { $($in_k:ident : $in_v:expr),* $(,)? })*
        $(block $bl_target:ident { $($bl_k:ident : $bl_v:expr),* $(,)? })*
    ) => {{
        SyntaxStylesSettings {
            $($in_target: InlineStyleOverride {
                $($in_k: preset_field_val!($in_k, $in_v),)*
                ..InlineStyleOverride::default()
            },)*
            $($bl_target: BlockStyleOverride {
                $($bl_k: preset_field_val!($bl_k, $bl_v),)*
                ..BlockStyleOverride::default()
            },)*
            ..SyntaxStylesSettings::default()
        }
    }};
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

    const fn meta(self) -> (&'static str, AccentPalette, (f32, f32)) {
        match self {
            Self::Default => ("default", AccentPalette::Indigo, (1.6, 6.0)),
            Self::Technical => ("technical", AccentPalette::Indigo, (1.62, 7.0)),
            Self::Academic => ("academic", AccentPalette::Graphite, (1.72, 8.0)),
            Self::WarmReading => ("warm-reading", AccentPalette::Amber, (1.78, 10.0)),
            Self::FocusContrast => ("focus-contrast", AccentPalette::Violet, (1.65, 8.0)),
        }
    }

    /// Stable kebab-case identifier used in UI keys and CLI arguments.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        self.meta().0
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
        self.meta().1
    }

    /// The tuned `(line_height, paragraph_spacing)` rhythm for this preset.
    #[must_use]
    pub const fn typography_rhythm(self) -> (f32, f32) {
        self.meta().2
    }

    /// Builds the declarative `[styles]` overrides for this preset.
    #[must_use]
    pub fn syntax_styles(self) -> SyntaxStylesSettings {
        match self {
            Self::Default => SyntaxStylesSettings::default(),
            Self::Technical => preset_styles! {
                inline strong { color: "amber", weight: 680 }
                inline inline_code { color: "cyan", background: "indigo", radius: 4.0 }
                inline link { color: "indigo", underline: true }
                block h1 { accent_color: "indigo", border_left: 3.0, border_bottom: 1.0, padding_x: 10.0, margin_top: 26.0, margin_bottom: 10.0 }
                block h2 { accent_color: "indigo", border_left: 2.0, padding_x: 8.0, margin_top: 20.0, margin_bottom: 8.0 }
                block quote { accent_color: "cyan", border_left: 3.0, padding_x: 16.0, padding_y: 10.0, radius: 6.0 }
                block code_block { accent_color: "indigo", padding_x: 16.0, padding_y: 12.0, radius: 8.0 }
            },
            Self::Academic => preset_styles! {
                inline strong { color: "ink", weight: 700 }
                inline emphasis { color: "muted", italic: true }
                inline link { color: "indigo", underline: true }
                block h1 { font_scale: 1.75, weight: 650, border_bottom: 1.0, margin_top: 28.0, margin_bottom: 12.0 }
                block h2 { font_scale: 1.42, weight: 620, border_bottom: 1.0, margin_top: 22.0, margin_bottom: 8.0 }
                block quote { italic: true, border_left: 2.0, padding_x: 18.0, padding_y: 8.0, radius: 4.0 }
                block math_block { padding_x: 16.0, padding_y: 12.0, margin_top: 10.0, margin_bottom: 12.0, radius: 6.0 }
            },
            Self::WarmReading => preset_styles! {
                inline strong { color: "coral", weight: 660 }
                inline emphasis { color: "amber", italic: true }
                inline inline_code { color: "coral", radius: 4.0 }
                inline link { color: "amber", underline: true }
                block h1 { color: "amber", font_scale: 1.85, margin_top: 28.0, margin_bottom: 12.0 }
                block h2 { color: "coral", font_scale: 1.45, margin_top: 22.0, margin_bottom: 8.0 }
                block quote { accent_color: "amber", background: "amber", border_left: 3.0, padding_x: 16.0, padding_y: 10.0, radius: 8.0 }
                block code_block { accent_color: "amber", radius: 8.0, padding_x: 16.0, padding_y: 12.0 }
            },
            Self::FocusContrast => preset_styles! {
                inline strong { color: "amber", background: "amber", weight: 700, radius: 4.0 }
                inline inline_code { color: "cyan", background: "cyan", radius: 4.0 }
                inline link { color: "violet", underline: true }
                block h1 { color: "violet", background: "violet", accent_color: "violet", border_left: 4.0, padding_x: 12.0, padding_y: 6.0, radius: 6.0, margin_top: 26.0, margin_bottom: 10.0 }
                block h2 { color: "cyan", accent_color: "cyan", border_left: 3.0, padding_x: 10.0, padding_y: 4.0, radius: 4.0, margin_top: 20.0, margin_bottom: 8.0 }
                block quote { accent_color: "violet", background: "violet", border_left: 4.0, padding_x: 16.0, padding_y: 10.0, radius: 6.0 }
                block code_block { accent_color: "violet", padding_x: 16.0, padding_y: 12.0, radius: 8.0 }
                block table { accent_color: "violet", radius: 8.0 }
            },
        }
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
