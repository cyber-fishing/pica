//! The error type of every command and its exit-code mapping.

use std::path::PathBuf;
use std::process::ExitCode;

use pica_buffer::DecodeError;
use pica_export::ExportError;
use pica_workspace::{SidecarError, WorkspaceError};
use thiserror::Error;

/// Why a command could not run to completion. Every variant exits with code 2.
#[derive(Debug, Error)]
pub enum CliError {
    /// A workspace operation failed (sandbox, missing file, bad pattern).
    #[error("{0}")]
    Workspace(#[from] WorkspaceError),
    /// The export pipeline failed.
    #[error("{}", describe_export(.0))]
    Export(ExportError),
    /// Git failed while publishing; the message says what to do.
    #[error("{0}")]
    Git(#[from] pica_git::GitError),
    /// Content-addressed backup / sync operation failed.
    #[error("{0}")]
    Sync(#[from] pica_sync::SyncError),
    /// Live desktop IPC failed.
    #[error("live desktop IPC: {0}")]
    Ipc(#[from] pica_ipc::IpcError),
    /// Debug / headless / automation profile safety guard refused real user profile access.
    #[error("{0}")]
    ProfileGuard(#[from] pica_settings::ProfileGuardError),
    /// A control-plane or document command returned a structured domain error.
    #[error("{code}: {message}")]
    CommandFailed {
        /// Machine-readable error code.
        code: String,
        /// Human-readable error message.
        message: String,
    },
    /// The installed `pica` binary version does not match `--expect-version`.
    #[error("SKILL_VERSION_MISMATCH: skill expects Pica v{expected}, but this binary is v{actual}")]
    SkillVersionMismatch {
        /// Version expected by the caller or cached skill.
        expected: String,
        /// Version compiled into this `pica` binary.
        actual: String,
    },
    /// A file or stream could not be read or written.
    #[error("{context}: {source}")]
    Io {
        /// What was being done.
        context: String,
        /// The underlying error.
        source: std::io::Error,
    },
    /// A file is not valid UTF-8 text.
    #[error("cannot decode {}: {source}", path.display())]
    Decode {
        /// The file.
        path: PathBuf,
        /// The decoding failure.
        source: DecodeError,
    },
    /// Output could not be serialised.
    #[error("cannot serialise output: {0}")]
    Json(#[from] serde_json::Error),
    /// The arguments are valid for the parser but not for the command.
    #[error("{0}")]
    Usage(String),
}

impl CliError {
    /// Wraps an I/O error with a description of the operation.
    #[must_use]
    pub fn io(context: impl Into<String>, source: std::io::Error) -> Self {
        Self::Io {
            context: context.into(),
            source,
        }
    }

    /// The process exit code: always 2 (usage or runtime error).
    pub fn exit_code(&self) -> ExitCode {
        ExitCode::from(2)
    }

    /// The message on a single line, whatever the cause contained.
    #[must_use]
    pub fn one_line(&self) -> String {
        self.to_string()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Stable machine-readable error code for structured JSON error envelopes.
    #[must_use]
    pub fn code(&self) -> &str {
        match self {
            Self::CommandFailed { code, .. } => code.as_str(),
            Self::SkillVersionMismatch { .. } => "SKILL_VERSION_MISMATCH",
            Self::Ipc(pica_ipc::IpcError::Remote { code, .. }) => code.as_str(),
            Self::Ipc(_) => "IPC_ERROR",
            Self::Workspace(_) => "WORKSPACE_ERROR",
            Self::Export(_) => "EXPORT_ERROR",
            Self::Git(_) => "GIT_ERROR",
            Self::Sync(_) => "SYNC_ERROR",
            Self::ProfileGuard(_) => "PROFILE_GUARD_BLOCKED",
            Self::Io { .. } => "IO_ERROR",
            Self::Decode { .. } => "DECODE_ERROR",
            Self::Json(_) => "JSON_ERROR",
            Self::Usage(_) => "USAGE_ERROR",
        }
    }

    /// Actionable recovery suggestion for CLI users and autonomous AI agents.
    #[must_use]
    pub fn hint(&self) -> Option<String> {
        match self {
            Self::Ipc(pica_ipc::IpcError::Remote {
                hint: Some(h), ..
            }) => Some(h.clone()),
            Self::SkillVersionMismatch { expected, actual } => {
                Some(skill_mismatch_hint(expected, actual))
            }
            Self::CommandFailed { code, .. }
            | Self::Ipc(pica_ipc::IpcError::Remote { code, .. }) => hint_for_code(code),
            Self::Ipc(_) => Some(
                "Run `pica status --json` to check if Pica desktop is running, or pass `--headless` for disk-only workspace commands.".to_owned(),
            ),
            Self::ProfileGuard(_) => Some(
                "Pass an isolated temporary `--workspace <DIR>` or set `PICA_ISOLATED=1` in debug/automated sessions.".to_owned(),
            ),
            Self::Usage(msg) if msg.contains("--revision") => Some(
                "Run `pica doc read <PATH> --live --json` to obtain `revision` and pass `--revision <REV>`, or use `block_ref` edits.".to_owned(),
            ),
            Self::Usage(msg) if msg.contains("not running") => Some(
                "Launch Pica desktop (`pica open <DIR>`), or pass `--headless` for offline workspace commands.".to_owned(),
            ),
            Self::Usage(_) => Some(
                "Run `pica --help`, or `pica op capabilities --json` to inspect valid subcommands and flags.".to_owned(),
            ),
            Self::Workspace(_) => Some(
                "Run `pica doc list --json` to verify workspace-relative paths inside `--workspace <DIR>`.".to_owned(),
            ),
            _ => None,
        }
    }

    /// Structured JSON error envelope emitted on stderr when `--json` is active.
    #[must_use]
    pub fn json_envelope(&self) -> serde_json::Value {
        let mut err = serde_json::json!({
            "code": self.code(),
            "message": self.one_line(),
        });
        if let Some(hint) = self.hint()
            && let Some(obj) = err.as_object_mut()
        {
            obj.insert("hint".to_owned(), serde_json::Value::String(hint));
        }
        if let Self::SkillVersionMismatch { expected, actual } = self
            && let Some(obj) = err.as_object_mut()
        {
            obj.insert(
                "expected".to_owned(),
                serde_json::Value::String(expected.clone()),
            );
            obj.insert(
                "actual".to_owned(),
                serde_json::Value::String(actual.clone()),
            );
            obj.insert(
                "direction".to_owned(),
                serde_json::Value::String(skill_mismatch_direction(expected, actual).to_owned()),
            );
            obj.insert(
                "repository".to_owned(),
                serde_json::Value::String(PICA_REPOSITORY_URL.to_owned()),
            );
            obj.insert(
                "releases_url".to_owned(),
                serde_json::Value::String(PICA_RELEASES_URL.to_owned()),
            );
            obj.insert(
                "reinstall_skill".to_owned(),
                serde_json::json!([
                    "npx skills add cyber-fishing/pica",
                    "pica skill --install <skill-dir>",
                ]),
            );
            obj.insert(
                "upgrade_pica".to_owned(),
                serde_json::json!({
                    "releases_url": PICA_RELEASES_URL,
                    "macos_homebrew": "brew upgrade --cask pica",
                    "macos_script": "curl -fsSL https://cyber-fishing.github.io/pica/install-macos.sh | bash",
                }),
            );
        }
        serde_json::json!({
            "ok": false,
            "error": err,
        })
    }
}

/// Canonical GitHub repository URL for Pica.
pub(crate) const PICA_REPOSITORY_URL: &str = "https://github.com/cyber-fishing/pica";

/// Canonical latest-release download URL for Pica.
pub(crate) const PICA_RELEASES_URL: &str = "https://github.com/cyber-fishing/pica/releases/latest";

fn parse_semver_core(raw: &str) -> Option<(u64, u64, u64, bool)> {
    let trimmed = raw.trim().trim_start_matches('=').trim_start_matches('v');
    let without_build = trimmed.split_once('+').map_or(trimmed, |(c, _)| c);
    let (core, is_release) = match without_build.split_once('-') {
        Some((c, _)) => (c, false),
        None => (without_build, true),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch, is_release))
}

fn skill_mismatch_direction(expected: &str, actual: &str) -> &'static str {
    match (parse_semver_core(expected), parse_semver_core(actual)) {
        (Some(exp), Some(act)) if exp < act => "skill_outdated",
        (Some(exp), Some(act)) if act < exp => "binary_outdated",
        _ => "mismatch",
    }
}

fn skill_mismatch_hint(expected: &str, actual: &str) -> String {
    match skill_mismatch_direction(expected, actual) {
        "skill_outdated" => format!(
            "Your skill (v{expected}) is older than installed Pica v{actual}. Reinstall the skill from {PICA_REPOSITORY_URL} via `npx skills add cyber-fishing/pica` or overwrite locally with `pica skill --install <skill-dir>` (or run `pica skill`)."
        ),
        "binary_outdated" => format!(
            "Installed Pica (v{actual}) is older than the skill (v{expected}). Upgrade Pica at {PICA_RELEASES_URL} (macOS: `brew upgrade --cask pica` or `curl -fsSL https://cyber-fishing.github.io/pica/install-macos.sh | bash`), or refresh the skill to match local v{actual} with `pica skill --install <skill-dir>`."
        ),
        _ => format!(
            "Skill version ({expected}) does not match installed Pica v{actual}. Reinstall the skill from {PICA_REPOSITORY_URL} (`npx skills add cyber-fishing/pica` or `pica skill --install <skill-dir>`) or upgrade Pica at {PICA_RELEASES_URL}."
        ),
    }
}

fn hint_for_code(code: &str) -> Option<String> {
    match code.to_ascii_uppercase().as_str() {
        "REVISION_CONFLICT" | "STALE_REVISION" => Some(
            "Run `pica doc read <PATH> --json` to fetch the latest revision, or use `pica op cow begin` / `cow: true` to branch and 3-way merge.".to_owned(),
        ),
        "STALE_REF" => Some(
            "Run `pica doc outline <PATH> --json` to refresh `#<path>~<fp>` block references and retry.".to_owned(),
        ),
        "VERIFY_FAILED" => Some(
            "Inspect `new_errors[].block_ref` and `suggested_edit`, fix the newly introduced Markdown/LaTeX/Mermaid/link/table error, and retry.".to_owned(),
        ),
        "SECTION_NOT_FOUND" => Some(
            "Run `pica doc outline <PATH> --json` to list valid heading slugs.".to_owned(),
        ),
        "NOT_FOUND" | "DOCUMENT_NOT_FOUND" | "NOT_OPEN" => Some(
            "Run `pica doc list --json` to inspect available workspace-relative Markdown paths.".to_owned(),
        ),
        "WRITE_FORBIDDEN" | "READ_ONLY" | "FORBIDDEN" => Some(
            "Write is blocked by policy; preview with `--dry-run` or ask the user to change write mode.".to_owned(),
        ),
        "NO_WORKSPACE" | "WORKSPACE_MISMATCH" => Some(
            "Pass `--workspace <DIR>` matching the open workspace, or pass `--headless` for disk-only execution.".to_owned(),
        ),
        "SKILL_VERSION_MISMATCH" => Some(format!(
            "Reinstall the skill from {PICA_REPOSITORY_URL} (`npx skills add cyber-fishing/pica` or `pica skill --install <skill-dir>`) or upgrade Pica at {PICA_RELEASES_URL}."
        )),
        "SINGLE_FILE_DISALLOWED" | "PATH_OUTSIDE_WORKSPACE" => Some(
            "Pass `--workspace <DIR>` pointing to a folder workspace containing the note.".to_owned(),
        ),
        _ => None,
    }
}

impl From<ExportError> for CliError {
    fn from(error: ExportError) -> Self {
        Self::Export(error)
    }
}

impl From<SidecarError> for CliError {
    fn from(error: SidecarError) -> Self {
        match error {
            SidecarError::SingleFileModeDisallowed => Self::CommandFailed {
                code: "SINGLE_FILE_DISALLOWED".to_owned(),
                message: "sidecar storage is disallowed in single-file mode; pass --workspace <DIR> for a folder workspace".to_owned(),
            },
            SidecarError::PathOutsideWorkspace { path } => Self::CommandFailed {
                code: "PATH_OUTSIDE_WORKSPACE".to_owned(),
                message: format!(
                    "path is outside workspace (standalone single-file sidecars are disallowed): {}",
                    path.display()
                ),
            },
            SidecarError::InvalidWorkspaceRoot { path, reason } => Self::CommandFailed {
                code: "INVALID_WORKSPACE".to_owned(),
                message: format!("invalid workspace root {}: {reason}", path.display()),
            },
            SidecarError::InvalidDeviceId { device_id } => Self::CommandFailed {
                code: "INVALID_DEVICE_ID".to_owned(),
                message: format!("invalid sidecar device id: '{device_id}'"),
            },
            SidecarError::InvalidDocumentPath { path, reason } => Self::CommandFailed {
                code: "INVALID_DOCUMENT_PATH".to_owned(),
                message: format!("invalid document path '{path}': {reason}"),
            },
            SidecarError::InvalidData { path, reason } => Self::CommandFailed {
                code: "INVALID_SIDECAR_DATA".to_owned(),
                message: format!("invalid sidecar data in {}: {reason}", path.display()),
            },
            SidecarError::NotFound { id } => Self::CommandFailed {
                code: "COMMENT_NOT_FOUND".to_owned(),
                message: format!("comment thread not found: {id}"),
            },
            SidecarError::Io { path, source } => {
                Self::io(format!("sidecar i/o error on {}", path.display()), source)
            }
            SidecarError::Workspace(ws) => Self::Workspace(ws),
        }
    }
}

/// A user-facing message for an export failure.
fn describe_export(error: &ExportError) -> String {
    match error {
        ExportError::RuntimeUnavailable { detail } => format!(
            "the export runtime installed with Pica is missing, damaged or the wrong version \
             ({detail}); reinstall Pica"
        ),
        ExportError::Timeout => {
            "the export timed out; raise the limit with --timeout <SECONDS>".to_owned()
        }
        ExportError::Cancelled => "export cancelled".to_owned(),
        ExportError::Failed {
            tool,
            status,
            stderr,
        } => match status {
            Some(code) => format!("{tool} failed with status {code}: {}", head(stderr)),
            None => format!("{tool} was terminated by a signal: {}", head(stderr)),
        },
        ExportError::OutputExists { path } => {
            format!("{} already exists; choose a new name", path.display())
        }
        ExportError::SiteOutput { path, reason } => {
            format!("cannot export the site to {}: {reason}", path.display())
        }
        ExportError::SiteOutputModified { .. } => error.to_string(),
        ExportError::SiteConfig { .. } => error.to_string(),
        ExportError::SiteBroken { count, first } => format!(
            "the site has {count} broken link(s) or missing resource(s) (first: {first}); \
             run without --strict to export anyway"
        ),
        ExportError::Io { context, source } => format!("{context}: {source}"),
        ExportError::Mermaid { index, message } => {
            format!(
                "cannot render Mermaid diagram {}: {}",
                index + 1,
                head(message)
            )
        }
    }
}

/// The most lines of a converter's output shown in an error message.
const OUTPUT_LINES: usize = 20;

/// The first [`OUTPUT_LINES`] lines of `output`, trimmed, with a marker when
/// there are more.
fn head(output: &str) -> String {
    let trimmed = output.trim();
    let mut lines = trimmed.lines();
    let shown: Vec<&str> = lines.by_ref().take(OUTPUT_LINES).collect();
    let mut text = shown.join("\n");
    if lines.next().is_some() {
        text.push_str("\n[further output omitted]");
    }
    text
}
