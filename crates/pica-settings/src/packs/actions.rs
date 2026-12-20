use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::validation::{validate_display_text, validate_slug, validate_version};
use super::{
    PACK_ACTION_DEFAULT_TIMEOUT_MS, PACK_ACTION_MAX_ARGV, PACK_ACTION_MAX_ENV,
    PACK_ACTION_MAX_TIMEOUT_MS, PACK_ACTION_MIN_TIMEOUT_MS, PACK_MAX_FILE_BYTES, PackError,
    PackManifest,
};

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

    pub(super) fn estimated_memory_bytes(&self) -> usize {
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
    validate_executable_token(program, "argv[0]")?;
    if is_env_wrapper(program) {
        validate_env_wrapper_argv(&argv[1..])?;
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

fn validate_executable_token(program: &str, context: &str) -> Result<(), PackError> {
    if program.trim().is_empty()
        || program.chars().any(|c| c.is_whitespace() || c.is_control())
        || program.contains('\0')
    {
        return Err(PackError::InvalidField {
            field: "actions.argv",
            reason: format!(
                "{context} must be a single executable path/name without whitespace or shell syntax"
            ),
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
    Ok(())
}

/// Validates arguments passed to an `env` wrapper so value-taking flags
/// (`-u`, `-C`, `--unset`, `--chdir`), shell-splitting flags (`-S`,
/// `--split-string`), unknown OS-specific flags, inline `KEY=VALUE` overrides,
/// or nested `env` invocations cannot bypass the shell ban or env allowlist.
fn validate_env_wrapper_argv(args: &[String]) -> Result<(), PackError> {
    let mut rest = args;
    loop {
        let mut idx = 0usize;
        let mut parse_flags = true;
        let mut found_target: Option<usize> = None;

        while idx < rest.len() {
            let arg = &rest[idx];
            if parse_flags && arg == "--" {
                parse_flags = false;
                idx += 1;
                continue;
            }
            if parse_flags && arg == "-" {
                idx += 1;
                continue;
            }
            if parse_flags && arg.starts_with("--") {
                if arg == "--ignore-environment" || arg == "--null" {
                    idx += 1;
                    continue;
                }
                if arg == "--unset" || arg == "--chdir" {
                    idx += 2;
                    continue;
                }
                if arg.starts_with("--unset=") || arg.starts_with("--chdir=") {
                    idx += 1;
                    continue;
                }
                return Err(PackError::InvalidField {
                    field: "actions.argv",
                    reason: format!(
                        "unsupported or shell-splitting env option '{arg}' is forbidden in Layer 0 actions"
                    ),
                });
            }
            if parse_flags && arg.starts_with('-') {
                let chars: Vec<char> = arg[1..].chars().collect();
                let mut consumes_next = false;
                for (pos, ch) in chars.iter().enumerate() {
                    match ch {
                        'i' | '0' => {}
                        'u' | 'C' => {
                            if pos + 1 == chars.len() {
                                consumes_next = true;
                            }
                            break;
                        }
                        _ => {
                            return Err(PackError::InvalidField {
                                field: "actions.argv",
                                reason: format!(
                                    "unsupported or shell-splitting env option '{arg}' is forbidden in Layer 0 actions"
                                ),
                            });
                        }
                    }
                }
                idx += if consumes_next { 2 } else { 1 };
                continue;
            }
            if let Some((key, value)) = arg.split_once('=') {
                validate_action_env_entry(key, value).map_err(|err| PackError::InvalidField {
                    field: "actions.argv",
                    reason: format!("forbidden inline env assignment in argv: {err}"),
                })?;
                idx += 1;
                continue;
            }
            found_target = Some(idx);
            break;
        }

        let Some(target_idx) = found_target else {
            return Err(PackError::InvalidField {
                field: "actions.argv",
                reason: "env wrapper must specify a direct target executable".to_owned(),
            });
        };
        let target = &rest[target_idx];
        validate_executable_token(target, "env target executable")?;
        if is_env_wrapper(target) {
            rest = &rest[target_idx + 1..];
            continue;
        }
        return Ok(());
    }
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
