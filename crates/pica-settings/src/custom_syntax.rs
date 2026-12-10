//! Global user-defined custom Markdown syntax rules persisted under
//! `[custom_syntax]` in `settings.toml`.
//!
//! Uses the exact same TOML schema as workspace-local `.pica-syntax.toml` files
//! (`[[custom_syntax.inline]]` and `[[custom_syntax.block]]`), so global rules
//! and workspace overrides merge cleanly by rule `id`.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::{SettingsError, SettingsSectionModel, is_valid_color_spec};

/// Maximum UTF-8 byte length for a custom syntax rule ID.
pub const CUSTOM_RULE_ID_MAX_BYTES: usize = 64;
/// Maximum UTF-8 byte length for a custom syntax rule display name.
pub const CUSTOM_RULE_NAME_MAX_BYTES: usize = 120;
/// Maximum UTF-8 byte length for a delimiter or regex pattern.
pub const CUSTOM_RULE_PATTERN_MAX_BYTES: usize = 256;
/// Maximum UTF-8 byte length for an inline icon prefix.
pub const CUSTOM_RULE_ICON_MAX_BYTES: usize = 24;
/// Minimum allowed custom inline font scale.
pub const CUSTOM_INLINE_FONT_SCALE_MIN: f32 = 0.75;
/// Maximum allowed custom inline font scale.
pub const CUSTOM_INLINE_FONT_SCALE_MAX: f32 = 1.35;
/// Maximum allowed custom inline corner radius.
pub const CUSTOM_INLINE_RADIUS_MAX: f32 = 12.0;
/// Maximum allowed custom block corner radius.
pub const CUSTOM_BLOCK_RADIUS_MAX: f32 = 20.0;
/// Maximum allowed custom block vertical margin.
pub const CUSTOM_BLOCK_MARGIN_Y_MAX: f32 = 48.0;
/// Maximum allowed custom block horizontal padding.
pub const CUSTOM_BLOCK_PADDING_X_MAX: f32 = 40.0;
/// Maximum allowed custom block vertical padding.
pub const CUSTOM_BLOCK_PADDING_Y_MAX: f32 = 32.0;
/// Minimum allowed custom block max width.
pub const CUSTOM_BLOCK_MAX_WIDTH_MIN: f32 = 220.0;
/// Maximum allowed custom block max width.
pub const CUSTOM_BLOCK_MAX_WIDTH_MAX: f32 = 1600.0;

const fn default_true() -> bool {
    true
}

/// Export degradation strategy for a custom inline syntax rule.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InlineExportStrategySetting {
    /// Strip custom delimiters and emit readable plain text.
    #[default]
    PlainText,
    /// Convert to standard Markdown bold (`**...**`).
    Bold,
    /// Convert to standard Markdown italic (`*...*`).
    Italic,
    /// Convert to standard Markdown inline code (`` `...` ``).
    Code,
    /// Wrap in square brackets (`[...]`).
    Brackets,
}

/// Export degradation strategy for a custom block syntax rule.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockExportStrategySetting {
    /// Degrade to a Markdown blockquote (`> **Title**\n> ...`).
    Blockquote,
    /// Degrade to a titled section (`#### Title\n\n...`).
    #[default]
    TitledSection,
    /// Strip fence markers and emit body paragraphs directly.
    PlainBody,
    /// Emit `<details><summary>...</summary>` for HTML and blockquote for Markdown/PDF.
    HtmlDetails,
}

/// Structural syntax form of a custom block rule.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CustomBlockKindSetting {
    /// Fenced container (`:::type title ... :::`).
    #[default]
    Fenced,
    /// Single-line directive (`:::type title`).
    Directive,
}

/// Persisted custom inline syntax rule (`[[custom_syntax.inline]]`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CustomInlineRuleSetting {
    /// Unique stable identifier (used when workspace `.pica-syntax.toml` overrides global rules).
    pub id: String,
    /// Human-readable display name.
    pub name: String,
    /// Whether this rule is active.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Opening delimiter (paired with `end`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start: Option<String>,
    /// Closing delimiter (paired with `start`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end: Option<String>,
    /// Linear-time Rust regex pattern (mutually exclusive with `start`/`end`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
    /// Foreground color (`#RGB`, `#RRGGBB`, or semantic token).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// Background pill color (`#RGB`, `#RRGGBB`, or semantic token).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
    /// Pill corner radius in logical pixels (`0.0..=12.0`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub border_radius: Option<f32>,
    /// Font scale multiplier (`0.75..=1.35`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_scale: Option<f32>,
    /// Short icon/badge prefix shown before inner text in Live mode.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon_prefix: Option<String>,
    /// Optional bold override.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bold: Option<bool>,
    /// Optional italic override.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub italic: Option<bool>,
    /// Readable export degradation strategy.
    #[serde(default)]
    pub export: InlineExportStrategySetting,
}

impl Default for CustomInlineRuleSetting {
    fn default() -> Self {
        Self {
            id: "focus-tag".to_owned(),
            name: "重点标记".to_owned(),
            enabled: true,
            start: Some("@@".to_owned()),
            end: Some("@@".to_owned()),
            pattern: None,
            color: Some("#B45309".to_owned()),
            background: Some("#FEF3C7".to_owned()),
            border_radius: Some(4.0),
            font_scale: Some(1.04),
            icon_prefix: Some("★ ".to_owned()),
            bold: Some(true),
            italic: None,
            export: InlineExportStrategySetting::Bold,
        }
    }
}

impl CustomInlineRuleSetting {
    /// Validates this inline rule's fields and numeric ranges.
    pub fn validate(&self) -> Result<(), SettingsError> {
        validate_rule_id(&self.id, "custom_syntax.inline.id")?;
        validate_name(&self.name, "custom_syntax.inline.name")?;
        if let Some(s) = &self.start
            && s.len() > CUSTOM_RULE_PATTERN_MAX_BYTES
        {
            return Err(SettingsError::InvalidValue {
                field: "custom_syntax.inline.start",
                reason: "delimiter exceeds 256 bytes",
            });
        }
        if let Some(e) = &self.end
            && e.len() > CUSTOM_RULE_PATTERN_MAX_BYTES
        {
            return Err(SettingsError::InvalidValue {
                field: "custom_syntax.inline.end",
                reason: "delimiter exceeds 256 bytes",
            });
        }
        if let Some(p) = &self.pattern
            && p.len() > CUSTOM_RULE_PATTERN_MAX_BYTES
        {
            return Err(SettingsError::InvalidValue {
                field: "custom_syntax.inline.pattern",
                reason: "pattern exceeds 256 bytes",
            });
        }
        if let Some(c) = &self.color
            && !is_valid_color_spec(c)
        {
            return Err(SettingsError::InvalidValue {
                field: "custom_syntax.inline.color",
                reason: "color must be #RGB, #RRGGBB, or a semantic token",
            });
        }
        if let Some(bg) = &self.background
            && !is_valid_color_spec(bg)
        {
            return Err(SettingsError::InvalidValue {
                field: "custom_syntax.inline.background",
                reason: "background must be #RGB, #RRGGBB, or a semantic token",
            });
        }
        if let Some(r) = self.border_radius {
            validate_f32_range(
                "custom_syntax.inline.border_radius",
                r,
                0.0,
                CUSTOM_INLINE_RADIUS_MAX,
            )?;
        }
        if let Some(scale) = self.font_scale {
            validate_f32_range(
                "custom_syntax.inline.font_scale",
                scale,
                CUSTOM_INLINE_FONT_SCALE_MIN,
                CUSTOM_INLINE_FONT_SCALE_MAX,
            )?;
        }
        if let Some(icon) = &self.icon_prefix
            && (icon.len() > CUSTOM_RULE_ICON_MAX_BYTES || icon.chars().any(char::is_control))
        {
            return Err(SettingsError::InvalidValue {
                field: "custom_syntax.inline.icon_prefix",
                reason: "icon_prefix must be at most 24 bytes without control characters",
            });
        }
        Ok(())
    }
}

/// Persisted custom block syntax rule (`[[custom_syntax.block]]`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CustomBlockRuleSetting {
    /// Unique stable identifier.
    pub id: String,
    /// Human-readable display name.
    pub name: String,
    /// Whether this rule is active.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Fenced container or single-line directive.
    #[serde(default)]
    pub kind: CustomBlockKindSetting,
    /// Fence keyword following `:::` (e.g. `card`, `fold`, `columns`).
    pub fence_type: String,
    /// Surface fill color.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
    /// Border color.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub border_color: Option<String>,
    /// Corner radius (`0.0..=20.0`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub border_radius: Option<f32>,
    /// Left accent bar color.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accent_bar_color: Option<String>,
    /// Whether to draw a top accent bar.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top_bar: Option<bool>,
    /// Outer vertical margin (`0.0..=48.0`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub margin_y: Option<f32>,
    /// Inner horizontal padding (`0.0..=40.0`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub padding_x: Option<f32>,
    /// Inner vertical padding (`0.0..=32.0`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub padding_y: Option<f32>,
    /// Whether the block supports collapsible toggle.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collapsible: Option<bool>,
    /// Whether a collapsible block starts collapsed by default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_collapsed: Option<bool>,
    /// Optional maximum block width (`220.0..=1600.0`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_width: Option<f32>,
    /// Optional column count (`1..=4`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub columns: Option<u8>,
    /// Readable export degradation strategy.
    #[serde(default)]
    pub export: BlockExportStrategySetting,
}

impl Default for CustomBlockRuleSetting {
    fn default() -> Self {
        Self {
            id: "card-block".to_owned(),
            name: "信息卡片".to_owned(),
            enabled: true,
            kind: CustomBlockKindSetting::Fenced,
            fence_type: "card".to_owned(),
            background: Some("indigo".to_owned()),
            border_color: Some("indigo".to_owned()),
            border_radius: Some(8.0),
            accent_bar_color: Some("indigo".to_owned()),
            top_bar: Some(false),
            margin_y: Some(10.0),
            padding_x: Some(16.0),
            padding_y: Some(12.0),
            collapsible: Some(false),
            default_collapsed: Some(false),
            max_width: None,
            columns: Some(1),
            export: BlockExportStrategySetting::TitledSection,
        }
    }
}

impl CustomBlockRuleSetting {
    /// Validates this block rule's fields and numeric ranges.
    pub fn validate(&self) -> Result<(), SettingsError> {
        validate_rule_id(&self.id, "custom_syntax.block.id")?;
        validate_name(&self.name, "custom_syntax.block.name")?;
        let ft = self.fence_type.trim();
        if ft.is_empty()
            || ft.len() > CUSTOM_RULE_ID_MAX_BYTES
            || !ft
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        {
            return Err(SettingsError::InvalidValue {
                field: "custom_syntax.block.fence_type",
                reason: "fence_type must be 1–64 ASCII alphanumeric, hyphen, or underscore characters",
            });
        }
        for (field, color_opt) in [
            ("custom_syntax.block.background", &self.background),
            ("custom_syntax.block.border_color", &self.border_color),
            (
                "custom_syntax.block.accent_bar_color",
                &self.accent_bar_color,
            ),
        ] {
            if let Some(c) = color_opt
                && !is_valid_color_spec(c)
            {
                return Err(SettingsError::InvalidValue {
                    field,
                    reason: "color must be #RGB, #RRGGBB, or a semantic token",
                });
            }
        }
        if let Some(r) = self.border_radius {
            validate_f32_range(
                "custom_syntax.block.border_radius",
                r,
                0.0,
                CUSTOM_BLOCK_RADIUS_MAX,
            )?;
        }
        if let Some(my) = self.margin_y {
            validate_f32_range(
                "custom_syntax.block.margin_y",
                my,
                0.0,
                CUSTOM_BLOCK_MARGIN_Y_MAX,
            )?;
        }
        if let Some(px) = self.padding_x {
            validate_f32_range(
                "custom_syntax.block.padding_x",
                px,
                0.0,
                CUSTOM_BLOCK_PADDING_X_MAX,
            )?;
        }
        if let Some(py) = self.padding_y {
            validate_f32_range(
                "custom_syntax.block.padding_y",
                py,
                0.0,
                CUSTOM_BLOCK_PADDING_Y_MAX,
            )?;
        }
        if let Some(mw) = self.max_width {
            validate_f32_range(
                "custom_syntax.block.max_width",
                mw,
                CUSTOM_BLOCK_MAX_WIDTH_MIN,
                CUSTOM_BLOCK_MAX_WIDTH_MAX,
            )?;
        }
        if let Some(cols) = self.columns
            && !(1..=4).contains(&cols)
        {
            return Err(SettingsError::InvalidValue {
                field: "custom_syntax.block.columns",
                reason: "columns must be in 1..=4",
            });
        }
        Ok(())
    }
}

/// Global custom syntax rules persisted under `[custom_syntax]` in `settings.toml`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CustomSyntaxSettings {
    /// Custom inline syntax rules.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inline: Vec<CustomInlineRuleSetting>,
    /// Custom block syntax rules.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub block: Vec<CustomBlockRuleSetting>,
}

impl CustomSyntaxSettings {
    /// Returns `true` when no inline or block custom syntax rules are configured.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.inline.is_empty() && self.block.is_empty()
    }

    /// Allocates a unique rule ID starting from `base`.
    #[must_use]
    pub fn next_unique_id(&self, base: &str) -> String {
        let seed: String = base
            .trim()
            .to_ascii_lowercase()
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        let seed = seed.trim_matches(['-', '_']);
        let seed = if seed.is_empty() { "rule" } else { seed };
        let exists = |cand: &str| {
            self.inline.iter().any(|r| r.id.eq_ignore_ascii_case(cand))
                || self.block.iter().any(|r| r.id.eq_ignore_ascii_case(cand))
        };
        if !exists(seed) {
            return seed.to_owned();
        }
        for idx in 2..=9999_u32 {
            let cand = format!("{seed}-{idx}");
            if !exists(&cand) {
                return cand;
            }
        }
        format!("{seed}-x")
    }
}

impl SettingsSectionModel for CustomSyntaxSettings {
    const KEY: &'static str = "custom_syntax";

    fn validate(&self) -> Result<(), SettingsError> {
        let mut seen = BTreeSet::new();
        for rule in &self.inline {
            rule.validate()?;
            if !seen.insert(rule.id.to_ascii_lowercase()) {
                return Err(SettingsError::InvalidValue {
                    field: "custom_syntax.inline.id",
                    reason: "duplicate custom syntax rule id",
                });
            }
        }
        for rule in &self.block {
            rule.validate()?;
            if !seen.insert(rule.id.to_ascii_lowercase()) {
                return Err(SettingsError::InvalidValue {
                    field: "custom_syntax.block.id",
                    reason: "duplicate custom syntax rule id",
                });
            }
        }
        Ok(())
    }
}

fn validate_rule_id(id: &str, field: &'static str) -> Result<(), SettingsError> {
    let trimmed = id.trim();
    if trimmed.is_empty() || trimmed.len() > CUSTOM_RULE_ID_MAX_BYTES {
        return Err(SettingsError::InvalidValue {
            field,
            reason: "rule id must contain 1–64 UTF-8 bytes",
        });
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        return Err(SettingsError::InvalidValue {
            field,
            reason: "rule id may contain only ASCII letters, digits, hyphens, and underscores",
        });
    }
    Ok(())
}

fn validate_name(name: &str, field: &'static str) -> Result<(), SettingsError> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed.len() > CUSTOM_RULE_NAME_MAX_BYTES
        || trimmed.chars().any(char::is_control)
    {
        return Err(SettingsError::InvalidValue {
            field,
            reason: "name must be 1–120 bytes without control characters",
        });
    }
    Ok(())
}

fn validate_f32_range(
    field: &'static str,
    value: f32,
    min: f32,
    max: f32,
) -> Result<(), SettingsError> {
    if !value.is_finite() || !(min..=max).contains(&value) {
        return Err(SettingsError::OutOfRange {
            field,
            value,
            min,
            max,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SETTINGS_VERSION, Settings};

    #[test]
    fn custom_syntax_settings_round_trip_and_validate() {
        let mut settings = Settings::default();
        assert!(settings.custom_syntax.is_empty());
        let default_toml = settings.to_toml().expect("default toml");
        assert!(!default_toml.contains("[custom_syntax]"));

        settings
            .custom_syntax
            .inline
            .push(CustomInlineRuleSetting::default());
        settings
            .custom_syntax
            .block
            .push(CustomBlockRuleSetting::default());
        let encoded = settings.to_toml().expect("serialize");
        assert!(encoded.contains("[[custom_syntax.inline]]"), "{encoded}");
        assert!(encoded.contains("[[custom_syntax.block]]"), "{encoded}");
        assert_eq!(Settings::from_toml(&encoded).expect("decode"), settings);

        // Duplicate IDs across inline and block are rejected.
        let mut dup = settings.clone();
        dup.custom_syntax.block[0].id = "focus-tag".to_owned();
        assert!(matches!(
            dup.validate(),
            Err(SettingsError::InvalidValue {
                field: "custom_syntax.block.id",
                ..
            })
        ));

        // Out-of-range columns rejected.
        let mut bad_cols = settings;
        bad_cols.custom_syntax.block[0].columns = Some(8);
        assert!(matches!(
            bad_cols.validate(),
            Err(SettingsError::InvalidValue {
                field: "custom_syntax.block.columns",
                ..
            })
        ));
    }

    #[test]
    fn version_sixteen_migrates_cleanly_with_empty_custom_syntax() {
        let loaded = Settings::from_toml("version = 16\n").expect("migrate v16");
        assert_eq!(loaded.version, SETTINGS_VERSION);
        assert!(loaded.custom_syntax.is_empty());
    }
}
