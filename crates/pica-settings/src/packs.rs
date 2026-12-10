//! Layer 0 declarative TOML extension pack schema, parser, and validator.
//!
//! Layer 0 packs (`pica-pack.toml`) contain zero executable code and cover
//! themes/syntax styles, snippets, document templates, and export presets with
//! sub-megabyte memory overhead and strict path/size/permission validation.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{
    AccentPalette, SettingsError, SettingsSectionModel, SyntaxStylesSettings, ThemeSetting,
    user_config_path,
};

/// Canonical filename for a Layer 0 pack manifest inside a pack directory.
pub const PACK_MANIFEST_FILE: &str = "pica-pack.toml";
/// Hard byte ceiling for a single Layer 0 pack manifest file (256 KiB).
pub const PACK_MAX_FILE_BYTES: usize = 256 * 1024;
/// Maximum number of snippets allowed in a single Layer 0 pack.
pub const PACK_MAX_SNIPPETS: usize = 64;
/// Maximum byte length of a single snippet body (16 KiB).
pub const PACK_MAX_SNIPPET_BODY_BYTES: usize = 16 * 1024;
/// Maximum number of document templates allowed in a single Layer 0 pack.
pub const PACK_MAX_TEMPLATES: usize = 32;
/// Maximum byte length of a single template body (64 KiB).
pub const PACK_MAX_TEMPLATE_BODY_BYTES: usize = 64 * 1024;
/// Maximum number of export presets allowed in a single Layer 0 pack.
pub const PACK_MAX_EXPORT_PRESETS: usize = 32;
/// Maximum number of extra metadata entries per export preset.
pub const PACK_MAX_EXPORT_METADATA: usize = 32;

/// Declarative Layer 0 permissions allowlist. Executable or host-mutating
/// permissions (such as `fs.write`, `net`, or `process`) are strictly forbidden
/// at Layer 0.
pub const LAYER0_ALLOWED_PERMISSIONS: [&str; 6] = [
    "theme",
    "styles",
    "snippets",
    "templates",
    "export_presets",
    "keybindings",
];

/// Export format slugs accepted inside a Layer 0 export preset.
pub const PACK_ALLOWED_EXPORT_FORMATS: [&str; 12] = [
    "json", "html", "docx", "epub", "odt", "rtf", "latex", "typst", "pptx", "pdf", "plain",
    "markdown",
];

/// A Layer 0 pack parsing, validation, or IO error.
#[derive(Debug, thiserror::Error)]
pub enum PackError {
    /// The manifest file exceeds [`PACK_MAX_FILE_BYTES`].
    #[error("pack manifest exceeds maximum allowed size of {limit} bytes (got {actual} bytes)")]
    Oversized {
        /// Actual size in bytes.
        actual: usize,
        /// Hard limit in bytes.
        limit: usize,
    },
    /// A path traverses outside its pack root or uses forbidden separators.
    #[error("unsafe path in pack {field}: {reason}")]
    UnsafePath {
        /// Field or source path that failed validation.
        field: &'static str,
        /// Human-readable reason.
        reason: &'static str,
    },
    /// The TOML syntax or schema did not match [`PackManifest`].
    #[error("malformed pack manifest TOML: {0}")]
    Toml(#[from] toml::de::Error),
    /// A manifest field violated its safety or semantic constraint.
    #[error("invalid pack field '{field}': {reason}")]
    InvalidField {
        /// Dotted field path.
        field: &'static str,
        /// Explanation of the constraint violation.
        reason: String,
    },
    /// Embedded syntax style overrides failed [`SyntaxStylesSettings::validate`].
    #[error("invalid pack styles: {0}")]
    InvalidStyles(#[from] SettingsError),
    /// A filesystem error occurred while reading the pack manifest.
    #[error("cannot read pack manifest {}: {source}", path.display())]
    Io {
        /// Affected path.
        path: PathBuf,
        /// Underlying IO error.
        source: std::io::Error,
    },
}

/// Optional theme and syntax style overrides bundled in a Layer 0 pack.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PackThemeOverride {
    /// Optional base appearance mode (`system`, `light`, or `dark`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base: Option<ThemeSetting>,
    /// Optional workbench accent palette override.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accent: Option<AccentPalette>,
    /// Optional per-syntax Markdown block and inline style overrides.
    #[serde(default, skip_serializing_if = "SyntaxStylesSettings::is_empty")]
    pub styles: SyntaxStylesSettings,
}

impl PackThemeOverride {
    /// Whether no theme or syntax style overrides are specified.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.base.is_none() && self.accent.is_none() && self.styles.is_empty()
    }

    /// Estimated heap memory footprint in bytes.
    #[must_use]
    pub fn estimated_memory_bytes(&self) -> usize {
        std::mem::size_of::<Self>() + estimate_styles_heap(&self.styles)
    }
}

/// A declarative text snippet provided by a Layer 0 pack.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackSnippet {
    /// Short trigger keyword (e.g. `callout`, `meeting`).
    pub trigger: String,
    /// Human-readable snippet title shown in pickers.
    pub title: String,
    /// Markdown text inserted when triggered.
    pub body: String,
    /// Optional short description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

impl PackSnippet {
    fn estimated_memory_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.trigger.capacity()
            + self.title.capacity()
            + self.body.capacity()
            + self.description.as_ref().map_or(0, String::capacity)
    }
}

/// A declarative new-document template provided by a Layer 0 pack.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackTemplate {
    /// Stable identifier within the pack.
    pub id: String,
    /// Human-readable template title.
    pub title: String,
    /// Optional suggested basename (must not contain path separators or `..`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filename_pattern: Option<String>,
    /// Markdown template content.
    pub body: String,
}

impl PackTemplate {
    fn estimated_memory_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.id.capacity()
            + self.title.capacity()
            + self.filename_pattern.as_ref().map_or(0, String::capacity)
            + self.body.capacity()
    }
}

/// A declarative document export preset provided by a Layer 0 pack.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackExportPreset {
    /// Stable preset identifier within the pack.
    pub id: String,
    /// Human-readable preset title.
    pub title: String,
    /// Target export format slug (e.g. `pdf`, `html`, `docx`, `typst`).
    pub format: String,
    /// Optional export theme name (`default`, `academic`, `minimal`, etc.).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
    /// Whether to emit a standalone document.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub standalone: Option<bool>,
    /// Whether to include a table of contents.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub toc: Option<bool>,
    /// Optional scalar metadata key-value pairs forwarded to export templates.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra_metadata: BTreeMap<String, String>,
}

impl PackExportPreset {
    fn estimated_memory_bytes(&self) -> usize {
        let meta_bytes: usize = self
            .extra_metadata
            .iter()
            .map(|(k, v)| k.capacity() + v.capacity() + 64)
            .sum();
        std::mem::size_of::<Self>()
            + self.id.capacity()
            + self.title.capacity()
            + self.format.capacity()
            + self.theme.as_ref().map_or(0, String::capacity)
            + meta_bytes
    }
}

/// A validated Layer 0 declarative extension pack (`pica-pack.toml`).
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

        Ok(())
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
    }
}

/// Returns the user-level Layer 0 packs directory (`<config_dir>/packs`).
#[must_use]
pub fn user_packs_dir(config_dir: Option<&Path>) -> PathBuf {
    match config_dir {
        Some(dir) => dir.join("packs"),
        None => user_config_path()
            .parent()
            .map_or_else(|| PathBuf::from("packs"), |parent| parent.join("packs")),
    }
}

/// Returns the workspace-level Layer 0 packs directory (`<workspace>/.pica-packs`).
#[must_use]
pub fn workspace_packs_dir(workspace_root: &Path) -> PathBuf {
    workspace_root.join(".pica-packs")
}

/// Validates that `candidate` stays strictly inside `root` without path traversal
/// or escaping symlinks.
///
/// # Errors
///
/// Returns [`PackError::UnsafePath`] if `candidate` traverses above `root` or
/// resolves via symlink outside `root`.
pub fn ensure_contained_pack_path(root: &Path, candidate: &Path) -> Result<PathBuf, PackError> {
    if candidate
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(PackError::UnsafePath {
            field: "path",
            reason: "parent directory traversal ('..') is forbidden",
        });
    }
    let canonical_root = std::fs::canonicalize(root).map_err(|source| PackError::Io {
        path: root.to_path_buf(),
        source,
    })?;
    let canonical_candidate = std::fs::canonicalize(candidate).map_err(|source| PackError::Io {
        path: candidate.to_path_buf(),
        source,
    })?;
    if !canonical_candidate.starts_with(&canonical_root) {
        return Err(PackError::UnsafePath {
            field: "path",
            reason: "pack path escapes its pack root directory",
        });
    }
    Ok(canonical_candidate)
}

fn validate_slug(field: &'static str, value: &str, max_len: usize) -> Result<(), PackError> {
    if value.is_empty() || value.len() > max_len {
        return Err(PackError::InvalidField {
            field,
            reason: format!("must be 1..={max_len} ASCII characters"),
        });
    }
    if value.contains("..") || value.contains('/') || value.contains('\\') {
        return Err(PackError::UnsafePath {
            field,
            reason: "identifier must not contain path separators or '..'",
        });
    }
    let Some(first) = value.bytes().next() else {
        return Err(PackError::InvalidField {
            field,
            reason: "must not be empty".to_owned(),
        });
    };
    if !first.is_ascii_alphanumeric() {
        return Err(PackError::InvalidField {
            field,
            reason: "must start with an ASCII letter or digit".to_owned(),
        });
    }
    if !value
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(PackError::InvalidField {
            field,
            reason: "must contain only lowercase ASCII letters, digits, '.', '_' or '-'".to_owned(),
        });
    }
    Ok(())
}

fn validate_version(version: &str) -> Result<(), PackError> {
    if version.is_empty() || version.len() > 40 {
        return Err(PackError::InvalidField {
            field: "version",
            reason: "version must be 1..=40 characters".to_owned(),
        });
    }
    if !version
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'))
    {
        return Err(PackError::InvalidField {
            field: "version",
            reason: "version contains invalid characters".to_owned(),
        });
    }
    Ok(())
}

fn validate_display_text(
    field: &'static str,
    value: &str,
    max_bytes: usize,
    allow_empty: bool,
) -> Result<(), PackError> {
    if (!allow_empty && value.trim().is_empty()) || value.len() > max_bytes {
        return Err(PackError::InvalidField {
            field,
            reason: format!("length must be within 0..={max_bytes} bytes and non-blank"),
        });
    }
    if value.chars().any(char::is_control) {
        return Err(PackError::InvalidField {
            field,
            reason: "must not contain control characters".to_owned(),
        });
    }
    Ok(())
}

fn validate_safe_filename_pattern(pattern: &str) -> Result<(), PackError> {
    if pattern.is_empty() || pattern.len() > 120 {
        return Err(PackError::InvalidField {
            field: "templates.filename_pattern",
            reason: "filename pattern must be 1..=120 bytes".to_owned(),
        });
    }
    if pattern.contains("..")
        || pattern.contains('/')
        || pattern.contains('\\')
        || pattern.contains('\0')
        || pattern.chars().any(char::is_control)
    {
        return Err(PackError::UnsafePath {
            field: "templates.filename_pattern",
            reason: "filename pattern must be a single filename without separators or '..'",
        });
    }
    Ok(())
}

fn estimate_styles_heap(styles: &SyntaxStylesSettings) -> usize {
    let inline = [
        &styles.strong,
        &styles.emphasis,
        &styles.inline_code,
        &styles.link,
        &styles.strikethrough,
        &styles.highlight,
    ]
    .into_iter()
    .map(|o| {
        o.color.as_ref().map_or(0, String::capacity)
            + o.background.as_ref().map_or(0, String::capacity)
    })
    .sum::<usize>();
    let block = [
        &styles.h1,
        &styles.h2,
        &styles.h3,
        &styles.h4,
        &styles.paragraph,
        &styles.quote,
        &styles.callout,
        &styles.code_block,
        &styles.table,
        &styles.math_block,
        &styles.thematic_break,
    ]
    .into_iter()
    .map(|o| {
        o.color.as_ref().map_or(0, String::capacity)
            + o.background.as_ref().map_or(0, String::capacity)
            + o.accent_color.as_ref().map_or(0, String::capacity)
    })
    .sum::<usize>();
    inline + block
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_PACK: &str = r##"
id = "pack.editorial-warm"
name = "Editorial Warm"
version = "1.0.0"
description = "Warm reading theme, callout snippet, meeting template, and academic PDF preset."
layer = 0
permissions = ["theme", "styles", "snippets", "templates", "export_presets"]

[theme]
base = "light"
accent = "amber"

[theme.styles.h1]
color = "#8B4513"
font_scale = 1.9

[theme.styles.quote]
border_left = 4.0
accent_color = "amber"

[[snippets]]
trigger = "callout"
title = "Callout Card"
body = "```callout-card\ntitle: Note\ntone: accent\nKey takeaway here.\n```"
description = "Insert a styled callout card fenced block."

[[templates]]
id = "meeting-notes"
title = "Meeting Notes"
filename_pattern = "meeting-{{date}}.md"
body = "# Meeting Notes\n\n## Agenda\n\n- \n"

[[export_presets]]
id = "academic-pdf"
title = "Academic PDF"
format = "pdf"
theme = "academic"
standalone = true
toc = true
"##;

    #[test]
    fn parses_valid_layer0_pack_with_sub_megabyte_memory() {
        let pack = PackManifest::parse_toml(SAMPLE_PACK).expect("valid pack");
        assert_eq!(pack.id, "pack.editorial-warm");
        assert_eq!(pack.layer, 0);
        assert_eq!(pack.snippets.len(), 1);
        assert_eq!(pack.templates.len(), 1);
        assert_eq!(pack.export_presets.len(), 1);
        let mem = pack.estimated_memory_bytes();
        assert!(
            mem > 0 && mem < 64 * 1024,
            "expected tiny footprint, got {mem}B"
        );
    }

    #[test]
    fn rejects_non_zero_layer_dangerous_permissions_and_path_traversal() {
        let wrong_layer = SAMPLE_PACK.replace("layer = 0", "layer = 1");
        assert!(matches!(
            PackManifest::parse_toml(&wrong_layer),
            Err(PackError::InvalidField { field: "layer", .. })
        ));

        let bad_perm = SAMPLE_PACK.replace("\"theme\"", "\"fs.write\"");
        assert!(matches!(
            PackManifest::parse_toml(&bad_perm),
            Err(PackError::InvalidField {
                field: "permissions",
                ..
            })
        ));

        let traversal = SAMPLE_PACK.replace("meeting-{{date}}.md", "../escape.md");
        assert!(matches!(
            PackManifest::parse_toml(&traversal),
            Err(PackError::UnsafePath {
                field: "templates.filename_pattern",
                ..
            })
        ));

        let bad_id = SAMPLE_PACK.replace("pack.editorial-warm", "../evil");
        assert!(matches!(
            PackManifest::parse_toml(&bad_id),
            Err(PackError::UnsafePath { field: "id", .. })
        ));
    }

    #[test]
    fn rejects_oversized_pack_manifests() {
        let huge = format!(
            "id = \"pack.huge\"\nname = \"Huge\"\nversion = \"1.0.0\"\nlayer = 0\ndescription = \"{}\"\n",
            "a".repeat(PACK_MAX_FILE_BYTES + 16)
        );
        assert!(matches!(
            PackManifest::parse_toml(&huge),
            Err(PackError::Oversized { .. })
        ));
    }
}
