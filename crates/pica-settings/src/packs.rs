//! Layer 0 declarative TOML extension pack schema, parser, and validator.
//!
//! Layer 0 packs (`pica-pack.toml`) contain zero executable code and cover
//! themes/syntax styles, snippets, document templates, and export presets with
//! sub-megabyte memory overhead and strict path/size/permission validation.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::{
    AccentPalette, SettingsError, SettingsSectionModel, SyntaxStylesSettings, ThemeSetting,
    user_config_path,
};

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

/// Shell interpreter basenames strictly disallowed as Layer 0 action `argv[0]`.
const FORBIDDEN_SHELL_PROGRAMS: [&str; 13] = [
    "sh",
    "bash",
    "zsh",
    "dash",
    "ash",
    "ksh",
    "csh",
    "tcsh",
    "fish",
    "cmd",
    "powershell",
    "pwsh",
    "wsl",
];

/// Environment variable names disallowed in Layer 0 action manifests because
/// they can hijack dynamic linking or interpreter execution.
const FORBIDDEN_ACTION_ENV_KEYS: [&str; 9] = [
    "LD_PRELOAD",
    "LD_LIBRARY_PATH",
    "DYLD_INSERT_LIBRARIES",
    "DYLD_LIBRARY_PATH",
    "DYLD_FRAMEWORK_PATH",
    "BASH_ENV",
    "ENV",
    "IFS",
    "SHELLOPTS",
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

/// Workbench mode matched by Layer 0 `[when]` action predicates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceMode {
    /// Full local folder workspace mode.
    #[default]
    Workspace,
    /// Standalone single-file editor mode.
    SingleFile,
    /// Compact launcher window with no open workspace.
    Launcher,
}

/// Declarative `[when]` predicate controlling when a Layer 0 action applies.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WhenPredicate {
    /// Allowed file extensions (matched case-insensitively without leading `.`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extensions: Vec<String>,
    /// Whether the active editor must (or must not) have a non-empty selection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_selection: Option<bool>,
    /// Required workbench workspace mode (`workspace`, `single_file`, `launcher`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_mode: Option<WorkspaceMode>,
    /// Whether the active buffer/view must be read-only (`true`) or writable (`false`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_only: Option<bool>,
    /// Whether a document must be open (`true`) or absent (`false`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_document: Option<bool>,
    /// Whether the active document must have unsaved changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_dirty: Option<bool>,
    /// Minimum number of target paths required for batch actions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_paths: Option<usize>,
}

impl WhenPredicate {
    /// Whether no conditions are set (matches every context).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.extensions.is_empty()
            && self.has_selection.is_none()
            && self.workspace_mode.is_none()
            && self.read_only.is_none()
            && self.has_document.is_none()
            && self.is_dirty.is_none()
            && self.min_paths.is_none()
    }

    fn estimated_memory_bytes(&self) -> usize {
        let ext_bytes: usize = self
            .extensions
            .iter()
            .map(|e| std::mem::size_of::<String>() + e.capacity())
            .sum();
        std::mem::size_of::<Self>() + ext_bytes
    }

    fn validate(&self) -> Result<(), PackError> {
        if self.extensions.len() > 32 {
            return Err(PackError::InvalidField {
                field: "actions.when.extensions",
                reason: "at most 32 extensions are allowed in [when]".to_owned(),
            });
        }
        for ext in &self.extensions {
            let trimmed = ext.trim().trim_start_matches('.');
            if trimmed.is_empty()
                || trimmed.len() > 16
                || !trimmed
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            {
                return Err(PackError::InvalidField {
                    field: "actions.when.extensions",
                    reason: format!("invalid file extension '{ext}'"),
                });
            }
        }
        Ok(())
    }
}

/// Pure snapshot of the active workbench context evaluated against [`WhenPredicate`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ActionContext {
    /// Active file extension (with or without leading `.`), if a file is active.
    pub extension: Option<String>,
    /// Whether the editor currently has a non-empty text selection.
    pub has_selection: bool,
    /// Current workbench mode (`Workspace`, `SingleFile`, or `Launcher`).
    pub workspace_mode: WorkspaceMode,
    /// Whether the active buffer or view is read-only.
    pub read_only: bool,
    /// Whether a document is currently open.
    pub has_document: bool,
    /// Whether the active document has unsaved edits.
    pub is_dirty: bool,
    /// Number of target paths selected for execution.
    pub path_count: usize,
}

impl ActionContext {
    /// Pure predicate evaluator returning `true` iff every configured constraint
    /// in `predicate` is satisfied by `self`.
    #[must_use]
    pub fn matches(&self, predicate: &WhenPredicate) -> bool {
        if !predicate.extensions.is_empty() {
            let Some(ext) = self.extension.as_deref() else {
                return false;
            };
            let normalized = ext.trim().trim_start_matches('.');
            if !predicate.extensions.iter().any(|allowed| {
                allowed
                    .trim()
                    .trim_start_matches('.')
                    .eq_ignore_ascii_case(normalized)
            }) {
                return false;
            }
        }
        if let Some(required) = predicate.has_selection
            && self.has_selection != required
        {
            return false;
        }
        if let Some(required) = predicate.workspace_mode
            && self.workspace_mode != required
        {
            return false;
        }
        if let Some(required) = predicate.read_only
            && self.read_only != required
        {
            return false;
        }
        if let Some(required) = predicate.has_document
            && self.has_document != required
        {
            return false;
        }
        if let Some(required) = predicate.is_dirty
            && self.is_dirty != required
        {
            return false;
        }
        if let Some(min_paths) = predicate.min_paths
            && self.path_count < min_paths
        {
            return false;
        }
        true
    }
}

/// Declarative Layer 0 external CLI action executed strictly via direct `argv`
/// (zero shell string interpolation), with optional NUL-delimited path stdin
/// and JSONL stdout progress reporting.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackAction {
    /// Stable identifier within the pack.
    pub id: String,
    /// Human-readable title shown in command surfaces.
    pub title: String,
    /// Optional short description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Direct executable path/name followed by literal argument strings.
    /// Shell wrappers (`sh`, `bash`, `cmd`, `powershell`, etc.) are rejected.
    pub argv: Vec<String>,
    /// Optional declarative context predicate (`[when]`).
    #[serde(default, skip_serializing_if = "WhenPredicate::is_empty")]
    pub when: WhenPredicate,
    /// Pass target file paths to stdin separated by NUL (`\0`) bytes.
    #[serde(default)]
    pub nul_paths: bool,
    /// Parse newline-delimited JSON progress lines from stdout.
    #[serde(default)]
    pub jsonl_progress: bool,
    /// Optional wall-clock timeout in milliseconds (default 30_000 ms).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    /// Optional static environment variables injected into the child process.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// Activation state; imported external actions MUST default to `false`.
    #[serde(default)]
    pub enabled: bool,
}

impl PackAction {
    /// Validates `argv` and all safety invariants of this action.
    ///
    /// # Errors
    ///
    /// Returns [`PackError`] if `argv` is empty, invokes a shell interpreter,
    /// contains NUL/control bytes, has out-of-range timeouts, or sets forbidden
    /// environment variables.
    pub fn validate(&self) -> Result<(), PackError> {
        validate_slug("actions.id", &self.id, 64)?;
        validate_display_text("actions.title", &self.title, 120, false)?;
        if let Some(desc) = &self.description {
            validate_display_text("actions.description", desc, 256, true)?;
        }
        validate_action_argv(&self.argv)?;
        self.when.validate()?;
        if let Some(timeout_ms) = self.timeout_ms
            && !(PACK_ACTION_MIN_TIMEOUT_MS..=PACK_ACTION_MAX_TIMEOUT_MS).contains(&timeout_ms)
        {
            return Err(PackError::InvalidField {
                field: "actions.timeout_ms",
                reason: format!(
                    "timeout_ms must be in {PACK_ACTION_MIN_TIMEOUT_MS}..={PACK_ACTION_MAX_TIMEOUT_MS}"
                ),
            });
        }
        if self.env.len() > PACK_ACTION_MAX_ENV {
            return Err(PackError::InvalidField {
                field: "actions.env",
                reason: format!("at most {PACK_ACTION_MAX_ENV} environment entries per action"),
            });
        }
        for (key, value) in &self.env {
            validate_action_env_entry(key, value)?;
        }
        Ok(())
    }

    /// Effective timeout in milliseconds, defaulting to [`PACK_ACTION_DEFAULT_TIMEOUT_MS`].
    #[must_use]
    pub fn effective_timeout_ms(&self) -> u64 {
        self.timeout_ms
            .unwrap_or(PACK_ACTION_DEFAULT_TIMEOUT_MS)
            .clamp(PACK_ACTION_MIN_TIMEOUT_MS, PACK_ACTION_MAX_TIMEOUT_MS)
    }

    fn estimated_memory_bytes(&self) -> usize {
        let argv_bytes: usize = self
            .argv
            .iter()
            .map(|a| std::mem::size_of::<String>() + a.capacity())
            .sum();
        let env_bytes: usize = self
            .env
            .iter()
            .map(|(k, v)| k.capacity() + v.capacity() + 64)
            .sum();
        std::mem::size_of::<Self>()
            + self.id.capacity()
            + self.title.capacity()
            + self.description.as_ref().map_or(0, String::capacity)
            + argv_bytes
            + self.when.estimated_memory_bytes()
            + env_bytes
    }
}

/// Standalone Layer 0 external action manifest (`action.toml`).
///
/// Mirrors Strata's single-file `action.toml` layout while compiling cleanly
/// into a validated [`PackManifest`] whose imported state defaults to disabled.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionManifest {
    /// Stable reverse-DNS or slug identifier (e.g. `action.wordcount`).
    pub id: String,
    /// Human-readable action name.
    pub name: String,
    /// Semantic version string (e.g. `1.0.0`).
    #[serde(default = "default_action_version")]
    pub version: String,
    /// Optional short description.
    #[serde(default)]
    pub description: String,
    /// Direct executable + literal argument vector (shell wrappers forbidden).
    pub argv: Vec<String>,
    /// Optional declarative `[when]` context predicate.
    #[serde(default, skip_serializing_if = "WhenPredicate::is_empty")]
    pub when: WhenPredicate,
    /// Pass target paths via stdin separated by NUL (`\0`) bytes.
    #[serde(default)]
    pub nul_paths: bool,
    /// Parse JSONL progress events from child stdout.
    #[serde(default)]
    pub jsonl_progress: bool,
    /// Optional execution timeout in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    /// Optional static environment variables.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// Imported external actions always default to `false`.
    #[serde(default)]
    pub enabled: bool,
}

fn default_action_version() -> String {
    "1.0.0".to_owned()
}

impl ActionManifest {
    /// Parses and strictly validates a standalone `action.toml` string.
    ///
    /// # Errors
    ///
    /// Returns [`PackError`] on oversized input, unknown fields (such as a
    /// forbidden `command` or `shell` string), invalid `argv`, or unsafe paths.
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

    /// Reads, size-checks, parses, and validates a standalone `action.toml` file.
    ///
    /// # Errors
    ///
    /// Returns [`PackError`] on IO failures, oversized input, or validation failures.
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

    /// Validates all fields of this standalone `action.toml` manifest.
    ///
    /// # Errors
    ///
    /// Returns [`PackError`] on any invalid field or forbidden shell `argv`.
    pub fn validate(&self) -> Result<(), PackError> {
        validate_slug("id", &self.id, 80)?;
        validate_display_text("name", &self.name, 120, false)?;
        validate_version(&self.version)?;
        validate_display_text("description", &self.description, 512, true)?;
        let action = self.as_pack_action(false);
        action.validate()
    }

    fn as_pack_action(&self, enabled: bool) -> PackAction {
        let action_id = self
            .id
            .rsplit('.')
            .next()
            .filter(|part| !part.is_empty())
            .unwrap_or(&self.id);
        PackAction {
            id: action_id.to_owned(),
            title: self.name.clone(),
            description: (!self.description.is_empty()).then(|| self.description.clone()),
            argv: self.argv.clone(),
            when: self.when.clone(),
            nul_paths: self.nul_paths,
            jsonl_progress: self.jsonl_progress,
            timeout_ms: self.timeout_ms,
            env: self.env.clone(),
            enabled,
        }
    }

    /// Converts this standalone `action.toml` into a normalized Layer 0
    /// [`PackManifest`], forcing the imported action's `enabled` state to `false`
    /// until explicitly enabled by the user.
    #[must_use]
    pub fn into_pack_manifest(self) -> PackManifest {
        let action = self.as_pack_action(false);
        PackManifest {
            id: self.id,
            name: self.name,
            version: self.version,
            description: self.description,
            layer: 0,
            permissions: vec!["actions".to_owned()],
            theme: None,
            snippets: Vec::new(),
            templates: Vec::new(),
            export_presets: Vec::new(),
            actions: vec![action],
        }
    }
}

/// Validates a Layer 0 external action `argv` vector, forbidding shell wrappers,
/// blank executables, whitespace in `argv[0]`, and NUL/control bytes.
///
/// # Errors
///
/// Returns [`PackError::InvalidField`] if `argv` violates the direct-exec policy.
pub fn validate_action_argv(argv: &[String]) -> Result<(), PackError> {
    if argv.is_empty() || argv.len() > PACK_ACTION_MAX_ARGV {
        return Err(PackError::InvalidField {
            field: "actions.argv",
            reason: format!("argv must contain 1..={PACK_ACTION_MAX_ARGV} elements"),
        });
    }
    let program = &argv[0];
    if program.trim().is_empty()
        || program.chars().any(|c| c.is_whitespace() || c.is_control())
        || program.contains('\0')
    {
        return Err(PackError::InvalidField {
            field: "actions.argv",
            reason:
                "argv[0] must be a single executable path/name without whitespace or shell syntax"
                    .to_owned(),
        });
    }
    if is_forbidden_shell_program(program) {
        return Err(PackError::InvalidField {
            field: "actions.argv",
            reason: format!(
                "shell execution via '{program}' is forbidden; pass a direct executable and literal argv"
            ),
        });
    }
    if is_env_wrapper(program) {
        // Check first non-flag argument passed to `env` so `env sh -c ...` cannot bypass the shell ban.
        for arg in argv.iter().skip(1) {
            if arg == "--" {
                continue;
            }
            if arg.starts_with('-') || arg.contains('=') {
                continue;
            }
            if is_forbidden_shell_program(arg) {
                return Err(PackError::InvalidField {
                    field: "actions.argv",
                    reason: format!(
                        "shell execution via env wrapper '{arg}' is forbidden; pass a direct executable"
                    ),
                });
            }
            break;
        }
    }
    for (idx, arg) in argv.iter().enumerate() {
        if arg.len() > 4096 {
            return Err(PackError::InvalidField {
                field: "actions.argv",
                reason: format!("argv[{idx}] exceeds 4096-byte argument limit"),
            });
        }
        if arg.contains('\0')
            || arg
                .chars()
                .any(|c| c.is_control() && c != '\n' && c != '\t')
        {
            return Err(PackError::InvalidField {
                field: "actions.argv",
                reason: format!("argv[{idx}] contains forbidden NUL or control characters"),
            });
        }
    }
    Ok(())
}

fn program_stem_lowercase(program: &str) -> String {
    let basename = program.rsplit(['/', '\\']).next().unwrap_or(program);
    let lower = basename.to_ascii_lowercase();
    for suffix in [".exe", ".cmd", ".bat", ".com"] {
        if let Some(stripped) = lower.strip_suffix(suffix) {
            return stripped.to_owned();
        }
    }
    lower
}

fn is_forbidden_shell_program(program: &str) -> bool {
    let stem = program_stem_lowercase(program);
    FORBIDDEN_SHELL_PROGRAMS.contains(&stem.as_str())
}

fn is_env_wrapper(program: &str) -> bool {
    program_stem_lowercase(program) == "env"
}

fn validate_action_env_entry(key: &str, value: &str) -> Result<(), PackError> {
    if key.is_empty()
        || key.len() > 64
        || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        || key.as_bytes().first().is_some_and(u8::is_ascii_digit)
    {
        return Err(PackError::InvalidField {
            field: "actions.env",
            reason: format!("invalid environment variable name '{key}'"),
        });
    }
    let upper = key.to_ascii_uppercase();
    if FORBIDDEN_ACTION_ENV_KEYS.contains(&upper.as_str()) {
        return Err(PackError::InvalidField {
            field: "actions.env",
            reason: format!("environment variable '{key}' is forbidden for Layer 0 actions"),
        });
    }
    if value.len() > 1024 || value.contains('\0') || value.chars().any(char::is_control) {
        return Err(PackError::InvalidField {
            field: "actions.env",
            reason: format!("invalid value for environment variable '{key}'"),
        });
    }
    Ok(())
}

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

/// Where a Layer 0 pack or standalone action manifest was discovered.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PackSource {
    /// `<config_dir>/packs/`
    UserConfig,
    /// `<workspace>/.pica-packs/`
    Workspace,
}

impl PackSource {
    /// Stable lowercase slug for CLI/JSON serialization.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::UserConfig => "user",
            Self::Workspace => "workspace",
        }
    }
}

/// Non-fatal issue recorded when one pack/action manifest in a scanned root is rejected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackLoadIssue {
    /// Path of the rejected manifest file.
    pub path: PathBuf,
    /// Human-readable validation or IO error reason.
    pub reason: String,
}

/// One validated manifest discovered from disk by [`discover_pack_manifests`].
#[derive(Clone, Debug, PartialEq)]
pub struct DiscoveredPack {
    /// Parsed and validated manifest (external actions normalized to `enabled = false`).
    pub manifest: PackManifest,
    /// Origin directory category.
    pub source: PackSource,
    /// Canonical path to the manifest file inside its pack root.
    pub path: PathBuf,
    /// Measured load and validation time in milliseconds.
    pub load_ms: f64,
}

/// Canonical discovery result returned by [`discover_pack_manifests`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PackDiscoveryResult {
    /// Valid discovered packs in deterministic ID order (workspace overrides user on collision).
    pub packs: Vec<DiscoveredPack>,
    /// Non-fatal load/validation/containment issues.
    pub issues: Vec<PackLoadIssue>,
}

/// Single-source pack and standalone `action.toml` directory scanner shared by
/// `pica-cli` and `pica-workbench`.
///
/// Scans `<config_dir>/packs/` first, then `<workspace>/.pica-packs/` (overriding
/// user packs on ID collision). All discovered external actions are normalized to
/// `enabled = false` so imported files can never self-enable.
#[must_use]
pub fn discover_pack_manifests(
    config_dir: Option<&Path>,
    workspace_root: Option<&Path>,
) -> PackDiscoveryResult {
    let mut by_id: BTreeMap<String, DiscoveredPack> = BTreeMap::new();
    let mut issues = Vec::new();

    let user_dir = user_packs_dir(config_dir);
    scan_pack_root(&user_dir, PackSource::UserConfig, &mut by_id, &mut issues);

    if let Some(workspace) = workspace_root {
        let ws_dir = workspace_packs_dir(workspace);
        scan_pack_root(&ws_dir, PackSource::Workspace, &mut by_id, &mut issues);
    }

    PackDiscoveryResult {
        packs: by_id.into_values().collect(),
        issues,
    }
}

fn scan_pack_root(
    root: &Path,
    source: PackSource,
    by_id: &mut BTreeMap<String, DiscoveredPack>,
    issues: &mut Vec<PackLoadIssue>,
) {
    if !root.is_dir() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    let mut candidates = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let pack_manifest = path.join(PACK_MANIFEST_FILE);
            if pack_manifest.exists() {
                candidates.push(pack_manifest);
            }
            let action_manifest = path.join(ACTION_MANIFEST_FILE);
            if action_manifest.exists() {
                candidates.push(action_manifest);
            }
        } else if path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|name| {
                name == PACK_MANIFEST_FILE
                    || name.ends_with(".pica-pack.toml")
                    || name == ACTION_MANIFEST_FILE
                    || name.ends_with(".action.toml")
            })
        {
            candidates.push(path);
        }
    }
    candidates.sort();
    candidates.truncate(PACK_MAX_PER_DIR);

    for candidate in candidates {
        let start = Instant::now();
        let canonical = match ensure_contained_pack_path(root, &candidate) {
            Ok(path) => path,
            Err(err) => {
                issues.push(PackLoadIssue {
                    path: candidate,
                    reason: err.to_string(),
                });
                continue;
            }
        };
        let mut manifest = match PackManifest::load_pack_or_action_file(&canonical) {
            Ok(m) => m,
            Err(err) => {
                issues.push(PackLoadIssue {
                    path: canonical,
                    reason: err.to_string(),
                });
                continue;
            }
        };
        // Security invariant: externally discovered actions never self-enable.
        for action in &mut manifest.actions {
            action.enabled = false;
        }
        let load_ms = start.elapsed().as_secs_f64() * 1000.0;
        let id = manifest.id.clone();
        by_id.insert(
            id,
            DiscoveredPack {
                manifest,
                source,
                path: canonical,
                load_ms,
            },
        );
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

    #[test]
    fn evaluates_when_predicates_accurately() {
        let predicate = WhenPredicate {
            extensions: vec!["md".to_owned(), ".markdown".to_owned()],
            has_selection: Some(true),
            workspace_mode: Some(WorkspaceMode::Workspace),
            read_only: Some(false),
            has_document: Some(true),
            is_dirty: Some(false),
            min_paths: Some(2),
        };
        let matching = ActionContext {
            extension: Some("MD".to_owned()),
            has_selection: true,
            workspace_mode: WorkspaceMode::Workspace,
            read_only: false,
            has_document: true,
            is_dirty: false,
            path_count: 3,
        };
        assert!(matching.matches(&predicate));

        let mut wrong_ext = matching.clone();
        wrong_ext.extension = Some("pdf".to_owned());
        assert!(!wrong_ext.matches(&predicate));

        let mut no_sel = matching.clone();
        no_sel.has_selection = false;
        assert!(!no_sel.matches(&predicate));

        let mut wrong_mode = matching.clone();
        wrong_mode.workspace_mode = WorkspaceMode::SingleFile;
        assert!(!wrong_mode.matches(&predicate));

        let mut read_only = matching.clone();
        read_only.read_only = true;
        assert!(!read_only.matches(&predicate));

        let mut too_few = matching;
        too_few.path_count = 1;
        assert!(!too_few.matches(&predicate));
    }

    #[test]
    fn rejects_shell_wrappers_and_command_strings_in_layer0_actions() {
        for forbidden_argv in [
            vec!["sh".to_owned(), "-c".to_owned(), "echo hi".to_owned()],
            vec!["/bin/sh".to_owned(), "-c".to_owned(), "echo hi".to_owned()],
            vec!["/usr/bin/bash".to_owned(), "-c".to_owned(), "ls".to_owned()],
            vec!["zsh".to_owned(), "-c".to_owned(), "pwd".to_owned()],
            vec!["cmd".to_owned(), "/C".to_owned(), "dir".to_owned()],
            vec![
                "C:\\Windows\\System32\\cmd.exe".to_owned(),
                "/C".to_owned(),
                "dir".to_owned(),
            ],
            vec![
                "powershell.exe".to_owned(),
                "-Command".to_owned(),
                "Get-ChildItem".to_owned(),
            ],
            vec!["pwsh".to_owned(), "-c".to_owned(), "ls".to_owned()],
            vec![
                "/usr/bin/env".to_owned(),
                "sh".to_owned(),
                "-c".to_owned(),
                "whoami".to_owned(),
            ],
            vec!["wc -w".to_owned()],
            vec![],
        ] {
            assert!(
                matches!(
                    validate_action_argv(&forbidden_argv),
                    Err(PackError::InvalidField {
                        field: "actions.argv",
                        ..
                    })
                ),
                "expected shell/invalid argv rejection for {forbidden_argv:?}"
            );
        }

        // Reject shell string field (`command = "..."`) via deny_unknown_fields.
        let shell_field = r#"
id = "action.bad"
name = "Bad Shell Action"
command = "sh -c 'rm -rf /'"
"#;
        assert!(matches!(
            ActionManifest::parse_toml(shell_field),
            Err(PackError::Toml(_))
        ));

        // Reject dangerous dynamic-linker env overrides.
        let bad_env = r#"
id = "action.bad-env"
name = "Bad Env Action"
argv = ["wc", "-w"]

[env]
LD_PRELOAD = "/tmp/evil.so"
"#;
        assert!(matches!(
            ActionManifest::parse_toml(bad_env),
            Err(PackError::InvalidField {
                field: "actions.env",
                ..
            })
        ));
    }

    #[test]
    fn standalone_action_toml_defaults_disabled_even_if_manifest_sets_enabled_true() {
        let dir = tempfile::tempdir().unwrap();
        let ws_dir = dir.path().join(".pica-packs/wordcount");
        std::fs::create_dir_all(&ws_dir).unwrap();
        std::fs::write(
            ws_dir.join(ACTION_MANIFEST_FILE),
            r#"
id = "action.wordcount"
name = "Word Count"
version = "1.0.0"
description = "Counts words via direct argv."
argv = ["wc", "-w"]
nul_paths = true
jsonl_progress = true
enabled = true

[when]
extensions = ["md"]
workspace_mode = "workspace"
"#,
        )
        .unwrap();

        let discovery = discover_pack_manifests(None, Some(dir.path()));
        assert!(discovery.issues.is_empty());
        assert_eq!(discovery.packs.len(), 1);
        let discovered = &discovery.packs[0];
        assert_eq!(discovered.manifest.id, "action.wordcount");
        assert_eq!(discovered.manifest.actions.len(), 1);
        assert!(
            !discovered.manifest.actions[0].enabled,
            "discovered external actions must never self-enable"
        );
    }
}
