use serde::{Deserialize, Serialize};

use crate::SettingsError;

/// The current on-disk schema version.
pub const SETTINGS_VERSION: u32 = 3;
/// Minimum body text size in logical pixels.
pub const FONT_SIZE_MIN: f32 = 10.0;
/// Maximum body text size in logical pixels.
pub const FONT_SIZE_MAX: f32 = 32.0;
/// Minimum line-height multiplier.
pub const LINE_HEIGHT_MIN: f32 = 1.2;
/// Maximum line-height multiplier.
pub const LINE_HEIGHT_MAX: f32 = 2.2;
/// Minimum paragraph spacing in logical pixels.
pub const PARAGRAPH_SPACING_MIN: f32 = 0.0;
/// Maximum paragraph spacing in logical pixels.
pub const PARAGRAPH_SPACING_MAX: f32 = 32.0;
/// Minimum spacing between leaves of one block in logical pixels.
pub const LEAF_SPACING_MIN: f32 = 0.0;
/// Maximum spacing between leaves of one block in logical pixels.
pub const LEAF_SPACING_MAX: f32 = 32.0;
/// Minimum extra advance between grapheme clusters in logical pixels.
pub const LETTER_SPACING_MIN: f32 = 0.0;
/// Maximum extra advance between grapheme clusters in logical pixels.
pub const LETTER_SPACING_MAX: f32 = 4.0;

const fn current_version() -> u32 {
    SETTINGS_VERSION
}

/// The complete persisted user settings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// The schema version. Missing version zero is migrated to the current one.
    #[serde(default = "current_version")]
    pub version: u32,
    /// Application-wide preferences such as the interface language.
    pub general: GeneralSettings,
    /// The built-in colour theme.
    pub theme: ThemeSetting,
    /// Text layout settings shared by all editor panes.
    pub typography: TypographySettings,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: SETTINGS_VERSION,
            general: GeneralSettings::default(),
            theme: ThemeSetting::default(),
            typography: TypographySettings::default(),
        }
    }
}

impl Settings {
    /// Rejects unsupported versions, non-finite numbers and unsafe ranges.
    pub fn validate(&self) -> Result<(), SettingsError> {
        if self.version != SETTINGS_VERSION {
            return Err(SettingsError::UnsupportedVersion(self.version.to_string()));
        }
        self.typography.validate()
    }

    /// Parses, migrates and validates a TOML document without writing anything.
    /// Every older version is migrated by filling the fields and sections it
    /// did not have from their defaults: version zero (the unversioned first
    /// draft), one (before leaf and letter spacing) and two (before the
    /// `[general]` section).
    pub fn from_toml(input: &str) -> Result<Self, SettingsError> {
        let document: toml::Value = toml::from_str(input)?;
        let version = match document.get("version") {
            None => 0,
            Some(toml::Value::Integer(version)) => match u32::try_from(*version) {
                Ok(version) => version,
                Err(_) => {
                    return Err(SettingsError::UnsupportedVersion(version.to_string()));
                }
            },
            Some(_) => {
                return Err(SettingsError::UnsupportedVersion("non-integer".to_owned()));
            }
        };
        if version > SETTINGS_VERSION {
            return Err(SettingsError::UnsupportedVersion(version.to_string()));
        }
        let mut settings: Self = toml::from_str(input)?;
        if version < SETTINGS_VERSION {
            settings.version = SETTINGS_VERSION;
        }
        settings.validate()?;
        Ok(settings)
    }

    /// Validates and serializes the current schema as pretty TOML.
    pub fn to_toml(&self) -> Result<String, SettingsError> {
        self.validate()?;
        Ok(toml::to_string_pretty(self)?)
    }
}

/// Application-wide preferences that belong to no other section.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GeneralSettings {
    /// The interface language.
    pub language: Language,
}

/// The interface language. The UI resolves [`Language::System`] against the
/// operating system's preferred languages.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Language {
    /// Follow the operating system, falling back to English.
    #[default]
    #[serde(rename = "system")]
    System,
    /// English.
    #[serde(rename = "en")]
    English,
    /// Simplified Chinese.
    #[serde(rename = "zh-CN")]
    SimplifiedChinese,
}

/// A built-in colour theme; the UI maps this to its semantic GPUI tokens.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeSetting {
    /// Light colours.
    #[default]
    Light,
    /// Dark colours.
    Dark,
}

/// Typography settings shared by every editor pane.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TypographySettings {
    /// Body font size in logical pixels (10–32).
    pub font_size: f32,
    /// Line height as a multiple of font size (1.2–2.2).
    pub line_height: f32,
    /// Space after top-level paragraphs/blocks in logical pixels (0–32).
    pub paragraph_spacing: f32,
    /// Space between nonblank leaves of one block in logical pixels (0–32).
    pub leaf_spacing: f32,
    /// Extra advance after each grapheme except the last, in logical pixels
    /// (0–4). This changes shaping, wrapping and hit-testing together.
    pub letter_spacing: f32,
}

impl Default for TypographySettings {
    fn default() -> Self {
        Self {
            font_size: 16.0,
            line_height: 1.6,
            paragraph_spacing: 6.0,
            leaf_spacing: 3.0,
            letter_spacing: 0.0,
        }
    }
}

impl TypographySettings {
    /// Rejects non-finite and out-of-range values with their dotted field name.
    pub fn validate(&self) -> Result<(), SettingsError> {
        for (field, value, min, max) in [
            (
                "typography.font_size",
                self.font_size,
                FONT_SIZE_MIN,
                FONT_SIZE_MAX,
            ),
            (
                "typography.line_height",
                self.line_height,
                LINE_HEIGHT_MIN,
                LINE_HEIGHT_MAX,
            ),
            (
                "typography.paragraph_spacing",
                self.paragraph_spacing,
                PARAGRAPH_SPACING_MIN,
                PARAGRAPH_SPACING_MAX,
            ),
            (
                "typography.leaf_spacing",
                self.leaf_spacing,
                LEAF_SPACING_MIN,
                LEAF_SPACING_MAX,
            ),
            (
                "typography.letter_spacing",
                self.letter_spacing,
                LETTER_SPACING_MIN,
                LETTER_SPACING_MAX,
            ),
        ] {
            if !value.is_finite() || value < min || value > max {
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_valid_and_round_trip() {
        let settings = Settings::default();
        let encoded = settings.to_toml().expect("serialize");
        let decoded = Settings::from_toml(&encoded).expect("parse");
        assert_eq!(decoded, settings);
        assert_eq!(decoded.version, SETTINGS_VERSION);
    }

    #[test]
    fn an_unversioned_document_migrates_and_fills_new_defaults() {
        let settings = Settings::from_toml("theme = 'dark'\n[typography]\nfont_size = 18.0\n")
            .expect("migrate");
        assert_eq!(settings.version, SETTINGS_VERSION);
        assert_eq!(settings.theme, ThemeSetting::Dark);
        assert_eq!(settings.typography.font_size, 18.0);
        assert_eq!(settings.typography.line_height, 1.6);
        assert_eq!(settings.typography.paragraph_spacing, 6.0);
        assert_eq!(settings.typography.leaf_spacing, 3.0);
        assert_eq!(settings.typography.letter_spacing, 0.0);
    }

    #[test]
    fn version_one_migrates_without_losing_existing_typography() {
        let settings = Settings::from_toml(
            "version = 1\ntheme = 'dark'\n[typography]\nfont_size = 21.0\nline_height = 1.7\nparagraph_spacing = 9.0\n",
        )
        .expect("migrate v1");
        assert_eq!(settings.version, SETTINGS_VERSION);
        assert_eq!(settings.typography.font_size, 21.0);
        assert_eq!(settings.typography.line_height, 1.7);
        assert_eq!(settings.typography.paragraph_spacing, 9.0);
        assert_eq!(settings.typography.leaf_spacing, 3.0);
        assert_eq!(settings.typography.letter_spacing, 0.0);
    }

    #[test]
    fn version_two_migrates_to_the_system_language() {
        let settings = Settings::from_toml(
            "version = 2\ntheme = 'dark'\n[typography]\nfont_size = 18.0\nletter_spacing = 1.0\n",
        )
        .expect("migrate v2");
        assert_eq!(settings.version, SETTINGS_VERSION);
        assert_eq!(settings.general.language, Language::System);
        assert_eq!(settings.theme, ThemeSetting::Dark);
        assert_eq!(settings.typography.font_size, 18.0);
        assert_eq!(settings.typography.letter_spacing, 1.0);
    }

    #[test]
    fn every_language_round_trips_by_its_written_name() {
        for (language, written) in [
            (Language::System, "system"),
            (Language::English, "en"),
            (Language::SimplifiedChinese, "zh-CN"),
        ] {
            let mut settings = Settings::default();
            settings.general.language = language;
            let encoded = settings.to_toml().expect("serialize");
            assert!(
                encoded.contains(&format!("language = \"{written}\"")),
                "{encoded}"
            );
            assert_eq!(Settings::from_toml(&encoded).expect("parse"), settings);
        }
    }

    #[test]
    fn unknown_languages_and_general_fields_are_rejected() {
        for input in [
            "version = 3\n[general]\nlanguage = 'fr'\n",
            "version = 3\n[general]\nlanguage = 'zh-TW'\n",
            "version = 3\n[general]\nlanguage = 3\n",
            "version = 3\n[general]\nunknown = true\n",
        ] {
            assert!(
                matches!(Settings::from_toml(input), Err(SettingsError::Corrupt(_))),
                "{input}"
            );
        }
    }

    #[test]
    fn unknown_versions_and_corruption_are_rejected() {
        assert!(matches!(
            Settings::from_toml("version = 99\n"),
            Err(SettingsError::UnsupportedVersion(version)) if version == "99"
        ));
        assert!(matches!(
            Settings::from_toml("version = 'later'\n"),
            Err(SettingsError::UnsupportedVersion(_))
        ));
        assert!(matches!(
            Settings::from_toml("[not toml"),
            Err(SettingsError::Corrupt(_))
        ));
        assert!(matches!(
            Settings::from_toml("version = 1\nunknown = true\n"),
            Err(SettingsError::Corrupt(_))
        ));
    }

    #[test]
    fn every_typography_range_rejects_bad_and_non_finite_values() {
        for (field, value) in [
            ("font_size", f32::NAN),
            ("font_size", 9.0),
            ("font_size", 33.0),
            ("line_height", f32::INFINITY),
            ("line_height", 1.1),
            ("line_height", 2.3),
            ("paragraph_spacing", -0.1),
            ("paragraph_spacing", 32.1),
            ("leaf_spacing", f32::NAN),
            ("leaf_spacing", -0.1),
            ("leaf_spacing", 32.1),
            ("letter_spacing", f32::INFINITY),
            ("letter_spacing", -0.1),
            ("letter_spacing", 4.1),
        ] {
            let mut settings = Settings::default();
            match field {
                "font_size" => settings.typography.font_size = value,
                "line_height" => settings.typography.line_height = value,
                "paragraph_spacing" => settings.typography.paragraph_spacing = value,
                "leaf_spacing" => settings.typography.leaf_spacing = value,
                "letter_spacing" => settings.typography.letter_spacing = value,
                _ => unreachable!("unknown test field"),
            }
            assert!(matches!(
                settings.validate(),
                Err(SettingsError::OutOfRange { field: actual, .. }) if actual == format!("typography.{field}")
            ));
        }
    }
}
