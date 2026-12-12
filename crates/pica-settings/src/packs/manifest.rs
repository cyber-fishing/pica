use std::collections::BTreeSet;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::actions::{ActionManifest, PackAction};
use super::validation::{
    validate_display_text, validate_safe_filename_pattern, validate_slug, validate_version,
};
use super::{
    ACTION_MANIFEST_FILE, LAYER0_ALLOWED_PERMISSIONS, PACK_ALLOWED_EXPORT_FORMATS,
    PACK_MAX_ACTIONS, PACK_MAX_EXPORT_METADATA, PACK_MAX_EXPORT_PRESETS, PACK_MAX_FILE_BYTES,
    PACK_MAX_SNIPPET_BODY_BYTES, PACK_MAX_SNIPPETS, PACK_MAX_TEMPLATE_BODY_BYTES,
    PACK_MAX_TEMPLATES, PackError, PackExportPreset, PackSnippet, PackTemplate, PackThemeOverride,
};
use crate::SettingsSectionModel;

/// A validated Layer 0 declarative extension pack (`pica-pack.toml` or `action.toml`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackManifest {
    /// Stable reverse-DNS or slug identifier (e.g. `pack.editorial-warm`).
    pub id: String,
    /// Human-readable display name.
    pub name: String,
    /// Semantic version string (e.g. `1.0.0`).
    pub version: String,
    /// Short user-facing description.
    #[serde(default)]
    pub description: String,
    /// Architecture tier; MUST be `0` for declarative packs.
    pub layer: u8,
    /// Explicit declarative capability scopes requested by this pack.
    #[serde(default)]
    pub permissions: Vec<String>,
    /// Optional theme and syntax style overrides.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<PackThemeOverride>,
    /// Optional reusable writing snippets.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub snippets: Vec<PackSnippet>,
    /// Optional new-document templates.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub templates: Vec<PackTemplate>,
    /// Optional single-document export presets.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub export_presets: Vec<PackExportPreset>,
    /// Optional direct-argv Layer 0 external CLI actions (disabled by default).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<PackAction>,
}

impl PackManifest {
    /// Parses and strictly validates a `pica-pack.toml` string.
    ///
    /// # Errors
    ///
    /// Returns [`PackError`] when the manifest exceeds [`PACK_MAX_FILE_BYTES`],
    /// contains malformed or unknown TOML fields, declares a layer other than
    /// `0`, requests disallowed permissions, or contains unsafe paths.
    pub fn parse_toml(raw: &str) -> Result<Self, PackError> {
        if raw.len() > PACK_MAX_FILE_BYTES {
            return Err(PackError::Oversized {
                actual: raw.len(),
                limit: PACK_MAX_FILE_BYTES,
            });
        }
        let manifest: Self = toml::from_str(raw)?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// Reads, size-checks, parses, and validates a `pica-pack.toml` file from disk.
    ///
    /// # Errors
    ///
    /// Returns [`PackError`] on IO failures, oversized files, path traversal, or
    /// schema validation errors.
    pub fn load_file(path: &Path) -> Result<Self, PackError> {
        let meta = std::fs::metadata(path).map_err(|source| PackError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        let file_len = usize::try_from(meta.len()).unwrap_or(usize::MAX);
        if file_len > PACK_MAX_FILE_BYTES {
            return Err(PackError::Oversized {
                actual: file_len,
                limit: PACK_MAX_FILE_BYTES,
            });
        }
        let raw = std::fs::read_to_string(path).map_err(|source| PackError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        Self::parse_toml(&raw)
    }

    /// Validates all Layer 0 manifest invariants.
    ///
    /// # Errors
    ///
    /// Returns [`PackError`] on any invalid identifier, layer mismatch,
    /// unauthorized permission, unsafe filename pattern, or invalid style value.
    pub fn validate(&self) -> Result<(), PackError> {
        validate_slug("id", &self.id, 80)?;
        validate_display_text("name", &self.name, 120, false)?;
        validate_version(&self.version)?;
        validate_display_text("description", &self.description, 512, true)?;
        if self.layer != 0 {
            return Err(PackError::InvalidField {
                field: "layer",
                reason: format!("Layer 0 packs must declare layer = 0, got {}", self.layer),
            });
        }

        let mut seen_perms = BTreeSet::new();
        for perm in &self.permissions {
            let trimmed = perm.trim();
            if !LAYER0_ALLOWED_PERMISSIONS.contains(&trimmed) {
                return Err(PackError::InvalidField {
                    field: "permissions",
                    reason: format!(
                        "permission '{trimmed}' is not allowed in Layer 0 packs (allowed: {})",
                        LAYER0_ALLOWED_PERMISSIONS.join(", ")
                    ),
                });
            }
            seen_perms.insert(trimmed);
        }

        if let Some(theme) = &self.theme {
            theme.styles.validate()?;
            if !theme.is_empty()
                && !self.permissions.is_empty()
                && !seen_perms.contains("theme")
                && !seen_perms.contains("styles")
            {
                return Err(PackError::InvalidField {
                    field: "permissions",
                    reason: "pack defines [theme] overrides without declaring 'theme' or 'styles' permission".to_owned(),
                });
            }
        }

        if self.snippets.len() > PACK_MAX_SNIPPETS {
            return Err(PackError::InvalidField {
                field: "snippets",
                reason: format!("at most {PACK_MAX_SNIPPETS} snippets are allowed per pack"),
            });
        }
        if !self.snippets.is_empty()
            && !self.permissions.is_empty()
            && !seen_perms.contains("snippets")
        {
            return Err(PackError::InvalidField {
                field: "permissions",
                reason: "pack defines [[snippets]] without declaring 'snippets' permission"
                    .to_owned(),
            });
        }
        let mut triggers = BTreeSet::new();
        for snippet in &self.snippets {
            validate_slug("snippets.trigger", &snippet.trigger, 48)?;
            if !triggers.insert(snippet.trigger.as_str()) {
                return Err(PackError::InvalidField {
                    field: "snippets.trigger",
                    reason: format!("duplicate snippet trigger '{}'", snippet.trigger),
                });
            }
            validate_display_text("snippets.title", &snippet.title, 120, false)?;
            if snippet.body.is_empty() || snippet.body.len() > PACK_MAX_SNIPPET_BODY_BYTES {
                return Err(PackError::InvalidField {
                    field: "snippets.body",
                    reason: format!("snippet body must be 1..={PACK_MAX_SNIPPET_BODY_BYTES} bytes"),
                });
            }
            if let Some(desc) = &snippet.description {
                validate_display_text("snippets.description", desc, 256, true)?;
            }
        }

        if self.templates.len() > PACK_MAX_TEMPLATES {
            return Err(PackError::InvalidField {
                field: "templates",
                reason: format!("at most {PACK_MAX_TEMPLATES} templates are allowed per pack"),
            });
        }
        if !self.templates.is_empty()
            && !self.permissions.is_empty()
            && !seen_perms.contains("templates")
        {
            return Err(PackError::InvalidField {
                field: "permissions",
                reason: "pack defines [[templates]] without declaring 'templates' permission"
                    .to_owned(),
            });
        }
        let mut template_ids = BTreeSet::new();
        for template in &self.templates {
            validate_slug("templates.id", &template.id, 64)?;
            if !template_ids.insert(template.id.as_str()) {
                return Err(PackError::InvalidField {
                    field: "templates.id",
                    reason: format!("duplicate template id '{}'", template.id),
                });
            }
            validate_display_text("templates.title", &template.title, 120, false)?;
            if let Some(pattern) = &template.filename_pattern {
                validate_safe_filename_pattern(pattern)?;
            }
            if template.body.is_empty() || template.body.len() > PACK_MAX_TEMPLATE_BODY_BYTES {
                return Err(PackError::InvalidField {
                    field: "templates.body",
                    reason: format!(
                        "template body must be 1..={PACK_MAX_TEMPLATE_BODY_BYTES} bytes"
                    ),
                });
            }
        }

        if self.export_presets.len() > PACK_MAX_EXPORT_PRESETS {
            return Err(PackError::InvalidField {
                field: "export_presets",
                reason: format!(
                    "at most {PACK_MAX_EXPORT_PRESETS} export presets are allowed per pack"
                ),
            });
        }
        if !self.export_presets.is_empty()
            && !self.permissions.is_empty()
            && !seen_perms.contains("export_presets")
        {
            return Err(PackError::InvalidField {
                field: "permissions",
                reason:
                    "pack defines [[export_presets]] without declaring 'export_presets' permission"
                        .to_owned(),
            });
        }
        let mut preset_ids = BTreeSet::new();
        for preset in &self.export_presets {
            validate_slug("export_presets.id", &preset.id, 64)?;
            if !preset_ids.insert(preset.id.as_str()) {
                return Err(PackError::InvalidField {
                    field: "export_presets.id",
                    reason: format!("duplicate export preset id '{}'", preset.id),
                });
            }
            validate_display_text("export_presets.title", &preset.title, 120, false)?;
            let format = preset.format.trim().to_ascii_lowercase();
            if !PACK_ALLOWED_EXPORT_FORMATS.contains(&format.as_str()) {
                return Err(PackError::InvalidField {
                    field: "export_presets.format",
                    reason: format!("unsupported export format '{}'", preset.format),
                });
            }
            if let Some(theme) = &preset.theme {
                validate_slug("export_presets.theme", theme, 64)?;
            }
            if preset.extra_metadata.len() > PACK_MAX_EXPORT_METADATA {
                return Err(PackError::InvalidField {
                    field: "export_presets.extra_metadata",
                    reason: format!(
                        "at most {PACK_MAX_EXPORT_METADATA} metadata entries per export preset"
                    ),
                });
            }
            for (key, value) in &preset.extra_metadata {
                validate_slug("export_presets.extra_metadata", key, 64)?;
                validate_display_text("export_presets.extra_metadata", value, 256, true)?;
            }
        }

        if self.actions.len() > PACK_MAX_ACTIONS {
            return Err(PackError::InvalidField {
                field: "actions",
                reason: format!("at most {PACK_MAX_ACTIONS} actions are allowed per pack"),
            });
        }
        if !self.actions.is_empty()
            && !self.permissions.is_empty()
            && !seen_perms.contains("actions")
        {
            return Err(PackError::InvalidField {
                field: "permissions",
                reason: "pack defines [[actions]] without declaring 'actions' permission"
                    .to_owned(),
            });
        }
        let mut action_ids = BTreeSet::new();
        for action in &self.actions {
            action.validate()?;
            if !action_ids.insert(action.id.as_str()) {
                return Err(PackError::InvalidField {
                    field: "actions.id",
                    reason: format!("duplicate action id '{}'", action.id),
                });
            }
        }

        Ok(())
    }

    /// Loads either a `pica-pack.toml` pack manifest or a standalone
    /// `action.toml` / `*.action.toml` manifest file into a normalized
    /// [`PackManifest`].
    ///
    /// # Errors
    ///
    /// Returns [`PackError`] on IO, size, syntax, or validation failures.
    pub fn load_pack_or_action_file(path: &Path) -> Result<Self, PackError> {
        let is_action_file = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|name| name == ACTION_MANIFEST_FILE || name.ends_with(".action.toml"));
        if is_action_file {
            Ok(ActionManifest::load_file(path)?.into_pack_manifest())
        } else {
            Self::load_file(path)
        }
    }

    /// Whether this pack declares any external CLI actions.
    #[must_use]
    pub fn has_actions(&self) -> bool {
        !self.actions.is_empty()
    }

    /// Estimates the in-memory footprint (bytes) of this loaded pack manifest.
    #[must_use]
    pub fn estimated_memory_bytes(&self) -> usize {
        let perms_bytes: usize = self
            .permissions
            .iter()
            .map(|p| std::mem::size_of::<String>() + p.capacity())
            .sum();
        let theme_bytes = self
            .theme
            .as_ref()
            .map_or(0, PackThemeOverride::estimated_memory_bytes);
        let snippet_bytes: usize = self
            .snippets
            .iter()
            .map(PackSnippet::estimated_memory_bytes)
            .sum();
        let template_bytes: usize = self
            .templates
            .iter()
            .map(PackTemplate::estimated_memory_bytes)
            .sum();
        let preset_bytes: usize = self
            .export_presets
            .iter()
            .map(PackExportPreset::estimated_memory_bytes)
            .sum();
        let action_bytes: usize = self
            .actions
            .iter()
            .map(PackAction::estimated_memory_bytes)
            .sum();
        std::mem::size_of::<Self>()
            + self.id.capacity()
            + self.name.capacity()
            + self.version.capacity()
            + self.description.capacity()
            + perms_bytes
            + theme_bytes
            + snippet_bytes
            + template_bytes
            + preset_bytes
            + action_bytes
    }
}
