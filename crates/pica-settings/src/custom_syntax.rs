//! Global user-defined custom Markdown syntax rules persisted under
//! `[custom_syntax]` in `settings.toml`.
//!
//! Directly re-exports the canonical schema from [`pica_markdown::custom_syntax`]
//! so global `settings.toml` (`[[custom_syntax.inline]]` / `[[custom_syntax.block]]`)
//! and workspace `.pica-syntax.toml` share a single set of types with zero
//! conversion glue.

use std::collections::BTreeSet;

pub use pica_markdown::custom_syntax::{
    BlockExportStrategy as BlockExportStrategySetting, CUSTOM_BLOCK_MARGIN_Y_MAX,
    CUSTOM_BLOCK_MAX_WIDTH_MAX, CUSTOM_BLOCK_MAX_WIDTH_MIN, CUSTOM_BLOCK_PADDING_X_MAX,
    CUSTOM_BLOCK_PADDING_Y_MAX, CUSTOM_BLOCK_RADIUS_MAX, CUSTOM_INLINE_FONT_SCALE_MAX,
    CUSTOM_INLINE_FONT_SCALE_MIN, CUSTOM_INLINE_RADIUS_MAX, CUSTOM_RULE_ICON_MAX_BYTES,
    CUSTOM_RULE_ID_MAX_BYTES, CUSTOM_RULE_NAME_MAX_BYTES, CUSTOM_RULE_PATTERN_MAX_BYTES,
    CustomBlockKind as CustomBlockKindSetting, CustomBlockRule as CustomBlockRuleSetting,
    CustomInlineRule as CustomInlineRuleSetting, CustomSyntaxRuleSet as CustomSyntaxSettings,
    InlineExportStrategy as InlineExportStrategySetting,
};

use crate::{SettingsError, SettingsSectionModel, is_valid_color_spec};

impl SettingsSectionModel for CustomSyntaxSettings {
    const KEY: &'static str = "custom_syntax";

    fn validate(&self) -> Result<(), SettingsError> {
        let mut seen = BTreeSet::new();
        for rule in &self.inline {
            validate_inline_rule(rule)?;
            if !seen.insert(rule.id.to_ascii_lowercase()) {
                return err("custom_syntax.inline.id", "duplicate custom syntax rule id");
            }
        }
        for rule in &self.block {
            validate_block_rule(rule)?;
            if !seen.insert(rule.id.to_ascii_lowercase()) {
                return err("custom_syntax.block.id", "duplicate custom syntax rule id");
            }
        }
        Ok(())
    }
}

fn err(field: &'static str, reason: &'static str) -> Result<(), SettingsError> {
    Err(SettingsError::InvalidValue { field, reason })
}

fn is_ascii_ident(raw: &str) -> bool {
    let t = raw.trim();
    !t.is_empty()
        && t.len() <= CUSTOM_RULE_ID_MAX_BYTES
        && t.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

fn validate_inline_rule(r: &CustomInlineRuleSetting) -> Result<(), SettingsError> {
    check_id(&r.id, "custom_syntax.inline.id")?;
    check_name(&r.name, "custom_syntax.inline.name")?;
    #[rustfmt::skip]
    let lens = [
        ("custom_syntax.inline.start", &r.start, "delimiter exceeds 256 bytes"),
        ("custom_syntax.inline.end", &r.end, "delimiter exceeds 256 bytes"),
        ("custom_syntax.inline.pattern", &r.pattern, "pattern exceeds 256 bytes"),
    ];
    for (f, v, why) in lens {
        if v.as_deref()
            .is_some_and(|s| s.len() > CUSTOM_RULE_PATTERN_MAX_BYTES)
        {
            return err(f, why);
        }
    }
    check_color("custom_syntax.inline.color", &r.color)?;
    check_color("custom_syntax.inline.background", &r.background)?;
    #[rustfmt::skip]
    let ranges = [
        ("custom_syntax.inline.border_radius", r.border_radius, 0.0, CUSTOM_INLINE_RADIUS_MAX),
        ("custom_syntax.inline.font_scale", r.font_scale, CUSTOM_INLINE_FONT_SCALE_MIN, CUSTOM_INLINE_FONT_SCALE_MAX),
    ];
    for (f, opt, min, max) in ranges {
        check_range(f, opt, min..=max)?;
    }
    if r.icon_prefix
        .as_deref()
        .is_some_and(|i| i.len() > CUSTOM_RULE_ICON_MAX_BYTES || i.chars().any(char::is_control))
    {
        return err(
            "custom_syntax.inline.icon_prefix",
            "icon_prefix must be at most 24 bytes without control characters",
        );
    }
    Ok(())
}

fn validate_block_rule(r: &CustomBlockRuleSetting) -> Result<(), SettingsError> {
    check_id(&r.id, "custom_syntax.block.id")?;
    check_name(&r.name, "custom_syntax.block.name")?;
    if !is_ascii_ident(&r.fence_type) {
        return err(
            "custom_syntax.block.fence_type",
            "fence_type must be 1–64 ASCII alphanumeric, hyphen, or underscore characters",
        );
    }
    check_color("custom_syntax.block.background", &r.background)?;
    check_color("custom_syntax.block.border_color", &r.border_color)?;
    check_color("custom_syntax.block.accent_bar_color", &r.accent_bar_color)?;
    #[rustfmt::skip]
    let ranges = [
        ("custom_syntax.block.border_radius", r.border_radius, 0.0, CUSTOM_BLOCK_RADIUS_MAX),
        ("custom_syntax.block.margin_y", r.margin_y, 0.0, CUSTOM_BLOCK_MARGIN_Y_MAX),
        ("custom_syntax.block.padding_x", r.padding_x, 0.0, CUSTOM_BLOCK_PADDING_X_MAX),
        ("custom_syntax.block.padding_y", r.padding_y, 0.0, CUSTOM_BLOCK_PADDING_Y_MAX),
        ("custom_syntax.block.max_width", r.max_width, CUSTOM_BLOCK_MAX_WIDTH_MIN, CUSTOM_BLOCK_MAX_WIDTH_MAX),
    ];
    for (f, opt, min, max) in ranges {
        check_range(f, opt, min..=max)?;
    }
    if r.columns.is_some_and(|c| !(1..=4).contains(&c)) {
        return err("custom_syntax.block.columns", "columns must be in 1..=4");
    }
    Ok(())
}

fn check_color(field: &'static str, opt: &Option<String>) -> Result<(), SettingsError> {
    if opt.as_deref().is_some_and(|c| !is_valid_color_spec(c)) {
        return err(field, "color must be #RGB, #RRGGBB, or a semantic token");
    }
    Ok(())
}

fn check_range(
    field: &'static str,
    opt: Option<f32>,
    bounds: std::ops::RangeInclusive<f32>,
) -> Result<(), SettingsError> {
    if let Some(value) = opt
        && (!value.is_finite() || !bounds.contains(&value))
    {
        return Err(SettingsError::OutOfRange {
            field,
            value,
            min: *bounds.start(),
            max: *bounds.end(),
        });
    }
    Ok(())
}

fn check_id(id: &str, field: &'static str) -> Result<(), SettingsError> {
    let trimmed = id.trim();
    if trimmed.is_empty() || trimmed.len() > CUSTOM_RULE_ID_MAX_BYTES {
        return err(field, "rule id must contain 1–64 UTF-8 bytes");
    }
    if !is_ascii_ident(trimmed) {
        return err(
            field,
            "rule id may contain only ASCII letters, digits, hyphens, and underscores",
        );
    }
    Ok(())
}

fn check_name(name: &str, field: &'static str) -> Result<(), SettingsError> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed.len() > CUSTOM_RULE_NAME_MAX_BYTES
        || trimmed.chars().any(char::is_control)
    {
        return err(field, "name must be 1–120 bytes without control characters");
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
        assert!(
            !settings
                .to_toml()
                .expect("default toml")
                .contains("[custom_syntax]")
        );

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

        let mut dup = settings.clone();
        dup.custom_syntax.block[0].id = "focus-tag".to_owned();
        assert_eq!(
            dup.validate().unwrap_err().field(),
            Some("custom_syntax.block.id")
        );

        let mut bad_cols = settings;
        bad_cols.custom_syntax.block[0].columns = Some(8);
        assert_eq!(
            bad_cols.validate().unwrap_err().field(),
            Some("custom_syntax.block.columns")
        );
    }

    #[test]
    fn version_sixteen_migrates_cleanly_with_empty_custom_syntax() {
        let loaded = Settings::from_toml("version = 16\n").expect("migrate v16");
        assert_eq!(loaded.version, SETTINGS_VERSION);
        assert!(loaded.custom_syntax.is_empty());
    }
}
