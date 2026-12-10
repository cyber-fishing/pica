//! Standalone local glossary vault preferences (`[glossary]` in `settings.toml`).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::{SettingsError, SettingsSectionModel};

/// Maximum UTF-8 byte length for a configured global glossary directory path.
pub const GLOSSARY_GLOBAL_DIR_MAX_BYTES: usize = 4096;

/// Persisted glossary vault preferences (`[glossary]` in `settings.toml`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GlossarySettings {
    /// Optional global glossary vault directory shared across workspaces.
    ///
    /// Workspace terms under `.pica-glossary/` (and legacy `.pica-glossary.md`)
    /// always take precedence over global terms on canonical term collision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub global_dir: Option<String>,
}

impl GlossarySettings {
    /// Returns `true` when all glossary preferences are at their default values.
    #[must_use]
    pub fn is_default(&self) -> bool {
        self.global_dir.is_none()
    }

    /// Resolves `global_dir` into a filesystem path, expanding a leading `~/`.
    #[must_use]
    pub fn global_dir_path(&self) -> Option<PathBuf> {
        let raw = self.global_dir.as_deref()?.trim();
        if raw.is_empty() {
            return None;
        }
        if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\"))
            && let Some(home) = home_dir()
        {
            return Some(home.join(rest));
        }
        if raw == "~"
            && let Some(home) = home_dir()
        {
            return Some(home);
        }
        Some(PathBuf::from(raw))
    }
}

impl SettingsSectionModel for GlossarySettings {
    const KEY: &'static str = "glossary";

    fn validate(&self) -> Result<(), SettingsError> {
        if let Some(dir) = &self.global_dir {
            let trimmed = dir.trim();
            if trimmed.is_empty() {
                return Err(SettingsError::InvalidValue {
                    field: "glossary.global_dir",
                    reason: "must not be empty when set",
                });
            }
            if dir.len() > GLOSSARY_GLOBAL_DIR_MAX_BYTES {
                return Err(SettingsError::InvalidValue {
                    field: "glossary.global_dir",
                    reason: "exceeds maximum allowed path length",
                });
            }
            if dir.contains('\0') || dir.chars().any(char::is_control) {
                return Err(SettingsError::InvalidValue {
                    field: "glossary.global_dir",
                    reason: "must not contain control characters or NUL bytes",
                });
            }
        }
        Ok(())
    }
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Settings;

    #[test]
    fn glossary_settings_default_omitted_and_round_trip() {
        let mut settings = Settings::default();
        assert!(settings.glossary.is_default());
        let encoded = settings.to_toml().expect("default toml");
        assert!(!encoded.contains("[glossary]"));

        settings.glossary.global_dir = Some("~/notes/glossary-vault".to_owned());
        assert!(!settings.glossary.is_default());
        let encoded = settings.to_toml().expect("custom toml");
        assert!(encoded.contains("[glossary]"));
        assert!(encoded.contains("global_dir = \"~/notes/glossary-vault\""));
        assert_eq!(Settings::from_toml(&encoded).expect("decode"), settings);
    }

    #[test]
    fn glossary_settings_rejects_invalid_paths() {
        for bad in [
            "",
            "   ",
            "bad\npath",
            "bad\0path",
            &"a".repeat(GLOSSARY_GLOBAL_DIR_MAX_BYTES + 1),
        ] {
            let mut settings = Settings::default();
            settings.glossary.global_dir = Some(bad.to_owned());
            assert!(matches!(
                settings.validate(),
                Err(SettingsError::InvalidValue {
                    field: "glossary.global_dir",
                    ..
                })
            ));
        }
    }

    #[test]
    fn version_sixteen_migrates_with_default_glossary_settings() {
        let loaded = Settings::from_toml("version = 16\n").expect("migrate v16");
        assert_eq!(loaded.glossary, GlossarySettings::default());
        assert_eq!(loaded.version, crate::SETTINGS_VERSION);
    }
}
