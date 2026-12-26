//! Serializable, workspace-shared lint configuration. No file I/O lives here.

use std::fmt;

use serde::{Deserialize, Serialize};

use super::DiagnosticSeverity;

/// The only configuration schema this version understands.
pub const LINT_CONFIG_VERSION: u32 = 1;
/// The smallest allowed number of consecutive blank lines.
pub const MIN_CONSECUTIVE_BLANK_LINES: u32 = 1;
/// The largest allowed number of consecutive blank lines.
pub const MAX_CONSECUTIVE_BLANK_LINES: u32 = 16;

/// Whether a lint rule is disabled, warns, or is an error.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LintLevel {
    /// Do not run or report the rule.
    Off,
    /// Report a warning.
    #[default]
    Warn,
    /// Report an error.
    Error,
}

impl LintLevel {
    /// The diagnostic severity, when the rule is enabled.
    pub(crate) const fn severity(self) -> DiagnosticSeverity {
        match self {
            Self::Off | Self::Warn => DiagnosticSeverity::Warning,
            Self::Error => DiagnosticSeverity::Error,
        }
    }
}

/// Rule switches. Missing fields use the defaults.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LintRules {
    /// `VML001`: whitespace before a line ending, except hard breaks/literals.
    pub trailing_whitespace: LintLevel,
    /// `VML002`: different bullet markers in one adjacent visual list.
    pub mixed_list_markers: LintLevel,
    /// `VML003`: more consecutive blank lines than the configured limit.
    pub consecutive_blank_lines: LintLevel,
}

impl LintRules {
    /// Returns `true` when every style lint rule is disabled.
    #[must_use]
    pub const fn all_off(&self) -> bool {
        matches!(self.trailing_whitespace, LintLevel::Off)
            && matches!(self.mixed_list_markers, LintLevel::Off)
            && matches!(self.consecutive_blank_lines, LintLevel::Off)
    }
}

/// Parameters shared by the lint rules.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LintOptions {
    /// How many blank lines are allowed before `VML003` reports the excess.
    pub max_consecutive_blank_lines: u32,
}

impl Default for LintOptions {
    fn default() -> Self {
        Self {
            max_consecutive_blank_lines: 1,
        }
    }
}

/// The complete `.pica-lint.toml` value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LintConfig {
    /// The configuration schema version. This field is required in a file.
    pub version: u32,
    /// Rule levels.
    #[serde(default)]
    pub rules: LintRules,
    /// Rule parameters.
    #[serde(default)]
    pub options: LintOptions,
}

impl Default for LintConfig {
    fn default() -> Self {
        Self {
            version: LINT_CONFIG_VERSION,
            rules: LintRules::default(),
            options: LintOptions::default(),
        }
    }
}

impl LintConfig {
    /// Rejects versions and parameters this implementation cannot honor.
    pub fn validate(&self) -> Result<(), LintConfigError> {
        if self.version != LINT_CONFIG_VERSION {
            return Err(LintConfigError::UnsupportedVersion(self.version));
        }
        let max = self.options.max_consecutive_blank_lines;
        if !(MIN_CONSECUTIVE_BLANK_LINES..=MAX_CONSECUTIVE_BLANK_LINES).contains(&max) {
            return Err(LintConfigError::InvalidBlankLineLimit(max));
        }
        Ok(())
    }
}

/// A syntactically valid configuration value that Pica cannot honor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LintConfigError {
    /// The file targets another schema.
    UnsupportedVersion(u32),
    /// The blank-line limit is outside its documented range.
    InvalidBlankLineLimit(u32),
}

impl fmt::Display for LintConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedVersion(version) => write!(
                f,
                "unsupported lint config version {version}; expected {LINT_CONFIG_VERSION}"
            ),
            Self::InvalidBlankLineLimit(value) => write!(
                f,
                "options.max_consecutive_blank_lines must be in \
                 {MIN_CONSECUTIVE_BLANK_LINES}..={MAX_CONSECUTIVE_BLANK_LINES}, got {value}"
            ),
        }
    }
}

impl std::error::Error for LintConfigError {}
