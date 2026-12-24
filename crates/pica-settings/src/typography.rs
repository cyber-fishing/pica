//! Typography preferences, left-margin line-number rail modes, and heading badge policies.

use serde::{Deserialize, Serialize};

use crate::SettingsError;
use crate::model::{
    FONT_SIZE_DEFAULT, FONT_SIZE_MAX, FONT_SIZE_MIN, LEAF_SPACING_MAX, LEAF_SPACING_MIN,
    LETTER_SPACING_MAX, LETTER_SPACING_MIN, LINE_HEIGHT_MAX, LINE_HEIGHT_MIN,
    MAX_LINE_WIDTH_DEFAULT, MAX_LINE_WIDTH_MAX, MAX_LINE_WIDTH_MIN, PAGE_MARGIN_DEFAULT,
    PAGE_MARGIN_MAX, PAGE_MARGIN_MIN, PARAGRAPH_SPACING_MAX, PARAGRAPH_SPACING_MIN,
    SettingsSectionModel,
};

/// Maximum byte length of a configured font family name or fallback list.
pub const FONT_FAMILY_MAX_BYTES: usize = 160;

const fn default_page_margin() -> f32 {
    PAGE_MARGIN_DEFAULT
}

const fn default_max_line_width() -> f32 {
    MAX_LINE_WIDTH_DEFAULT
}

/// Display policy for the read-only left-margin source line number rail in Live
/// and Reading modes (#594 Phase 1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LiveLineNumbersMode {
    /// Hide source line numbers in Live/Reading modes (Source mode still shows its gutter).
    Off,
    /// Quiet follow mode (default): zero numbers at rest; softly reveal the active
    /// caret or hovered block's source line number, while bookmarked lines keep `◆`.
    #[default]
    FocusHover,
    /// Always show ultra-subtle 1-based source line numbers in the left margin rail.
    SubtleAlways,
}

/// Placement policy for Markdown heading level indicators (`H1`–`H6`, #594 Phase 1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HeadingBadgeMode {
    /// Default trailing placement beside the heading's section-fold toggle so the
    /// left margin rail belongs cleanly to source line numbers and `◆` bookmarks.
    #[default]
    Trailing,
    /// Merge `H2·5` into the left margin rail on hover (falls back to trailing when
    /// the left margin rail is hidden or narrow-split backed off).
    MergedMargin,
    /// Hide heading level badges altogether.
    Hidden,
}

/// Typography settings shared by every editor pane.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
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
    /// Horizontal inner margin between the editor pane border and text column (12–180).
    #[serde(default = "default_page_margin")]
    pub page_margin: f32,
    /// Maximum reading column width in logical pixels (480–2400).
    #[serde(default = "default_max_line_width")]
    pub max_line_width: f32,
    /// Read-only left margin source line numbers mode in Live/Reading views (#594).
    #[serde(default)]
    pub live_line_numbers: LiveLineNumbersMode,
    /// Heading level badge placement policy (`H1`–`H6`, #594).
    #[serde(default)]
    pub heading_badge: HeadingBadgeMode,
    /// Optional preferred proportional body font family or CSS-style fallback list.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_family: Option<String>,
    /// Optional preferred monospace font family or CSS-style fallback list.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mono_font_family: Option<String>,
}

impl Default for TypographySettings {
    fn default() -> Self {
        Self {
            font_size: FONT_SIZE_DEFAULT,
            line_height: 1.6,
            paragraph_spacing: 6.0,
            leaf_spacing: 3.0,
            letter_spacing: 0.0,
            page_margin: PAGE_MARGIN_DEFAULT,
            max_line_width: MAX_LINE_WIDTH_DEFAULT,
            live_line_numbers: LiveLineNumbersMode::default(),
            heading_badge: HeadingBadgeMode::default(),
            font_family: None,
            mono_font_family: None,
        }
    }
}

fn validate_font_family(field: &'static str, family: &Option<String>) -> Result<(), SettingsError> {
    let Some(raw) = family.as_deref() else {
        return Ok(());
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(SettingsError::InvalidValue {
            field,
            reason: "font family must not be blank when set",
        });
    }
    if trimmed.len() > FONT_FAMILY_MAX_BYTES {
        return Err(SettingsError::InvalidValue {
            field,
            reason: "font family must be at most 160 bytes",
        });
    }
    if trimmed.chars().any(char::is_control) {
        return Err(SettingsError::InvalidValue {
            field,
            reason: "font family must not contain control characters",
        });
    }
    Ok(())
}

impl SettingsSectionModel for TypographySettings {
    const KEY: &'static str = "typography";

    fn validate(&self) -> Result<(), SettingsError> {
        #[rustfmt::skip]
        let ranges = [
            ("typography.font_size", self.font_size, FONT_SIZE_MIN, FONT_SIZE_MAX),
            ("typography.line_height", self.line_height, LINE_HEIGHT_MIN, LINE_HEIGHT_MAX),
            ("typography.paragraph_spacing", self.paragraph_spacing, PARAGRAPH_SPACING_MIN, PARAGRAPH_SPACING_MAX),
            ("typography.leaf_spacing", self.leaf_spacing, LEAF_SPACING_MIN, LEAF_SPACING_MAX),
            ("typography.letter_spacing", self.letter_spacing, LETTER_SPACING_MIN, LETTER_SPACING_MAX),
            ("typography.page_margin", self.page_margin, PAGE_MARGIN_MIN, PAGE_MARGIN_MAX),
            ("typography.max_line_width", self.max_line_width, MAX_LINE_WIDTH_MIN, MAX_LINE_WIDTH_MAX),
        ];
        for (field, value, min, max) in ranges {
            if !value.is_finite() || value < min || value > max {
                return Err(SettingsError::OutOfRange {
                    field,
                    value,
                    min,
                    max,
                });
            }
        }
        validate_font_family("typography.font_family", &self.font_family)?;
        validate_font_family("typography.mono_font_family", &self.mono_font_family)
    }
}
