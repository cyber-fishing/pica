//! Layer 0 declarative TOML extension pack schema, parser, and validator.
//!
//! Layer 0 packs (`pica-pack.toml`) contain zero executable code and cover
//! themes/syntax styles, snippets, document templates, and export presets with
//! sub-megabyte memory overhead and strict path/size/permission validation.

mod actions;
mod discovery;
mod manifest;
mod validation;

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::{AccentPalette, SettingsError, SyntaxStylesSettings, ThemeSetting};

pub use self::actions::{
    ActionContext, ActionManifest, PackAction, WhenPredicate, WorkspaceMode, validate_action_argv,
};
pub use self::discovery::{
    DiscoveredPack, PackDiscoveryResult, PackLoadIssue, PackSource, discover_pack_manifests,
    ensure_contained_pack_path, user_packs_dir, workspace_packs_dir,
};
pub use self::manifest::PackManifest;

/// Canonical filename for a Layer 0 pack manifest inside a pack directory.
pub const PACK_MANIFEST_FILE: &str = "pica-pack.toml";
/// Canonical filename for a standalone Layer 0 external action manifest.
pub const ACTION_MANIFEST_FILE: &str = "action.toml";
/// Maximum number of pack or action manifests scanned per root directory.
pub const PACK_MAX_PER_DIR: usize = 64;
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
/// Maximum number of external CLI actions allowed in a single Layer 0 pack.
pub const PACK_MAX_ACTIONS: usize = 32;
/// Maximum number of argv elements allowed for one Layer 0 action.
pub const PACK_ACTION_MAX_ARGV: usize = 64;
/// Maximum number of static environment variables allowed for one Layer 0 action.
pub const PACK_ACTION_MAX_ENV: usize = 32;
/// Default timeout for a Layer 0 external CLI action (30 seconds).
pub const PACK_ACTION_DEFAULT_TIMEOUT_MS: u64 = 30_000;
/// Minimum allowed timeout for a Layer 0 external CLI action (50 ms).
pub const PACK_ACTION_MIN_TIMEOUT_MS: u64 = 50;
/// Maximum allowed timeout for a Layer 0 external CLI action (5 minutes).
pub const PACK_ACTION_MAX_TIMEOUT_MS: u64 = 300_000;

/// Declarative Layer 0 permissions allowlist. Host-mutating sandbox scopes
/// (such as `fs.write`, `net`, or `process`) remain strictly forbidden at
/// Layer 0; external CLI actions use the explicit `actions` scope and start
/// disabled until opted in by the user.
pub const LAYER0_ALLOWED_PERMISSIONS: [&str; 7] = [
    "theme",
    "styles",
    "snippets",
    "templates",
    "export_presets",
    "keybindings",
    "actions",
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
mod tests;
