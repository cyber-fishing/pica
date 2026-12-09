//! Framework-free state, options, and output checks for single-document export.

use std::path::{Path, PathBuf};

use pica_buffer::Revision;
use pica_export::{
    CancelToken, ExportError, ExportFormat, ExportReport, ExportStage, ExportTheme, RuntimeStatus,
    supports_portable_directory,
};

/// Language-pack key for an [`ExportFormat`].
#[must_use]
pub fn format_label_key(format: ExportFormat) -> String {
    format!("export.format_{}", format.name())
}

/// User choices in the Export panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExportOptions {
    /// Target format.
    pub format: ExportFormat,
    /// Document theme.
    pub theme: ExportTheme,
    /// Whether to emit a complete standalone document (where optional).
    pub standalone: bool,
    /// Whether to embed resources in HTML output.
    pub embed_resources: bool,
    /// Whether to write a portable directory with an `assets/` folder.
    pub portable: bool,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            format: ExportFormat::Html,
            theme: ExportTheme::Light,
            standalone: true,
            embed_resources: true,
            portable: false,
        }
    }
}

/// Format-specific option toggles that apply to a format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FormatControls {
    /// Standalone toggle is meaningful.
    pub standalone: bool,
    /// Embed-resources toggle is meaningful.
    pub embed_resources: bool,
    /// Portable-directory toggle is meaningful.
    pub portable: bool,
}

impl ExportOptions {
    /// Which option switches apply to `self.format`.
    #[must_use]
    pub fn controls(&self) -> FormatControls {
        let source_like = matches!(
            self.format,
            ExportFormat::Html
                | ExportFormat::Latex
                | ExportFormat::Typst
                | ExportFormat::Rtf
                | ExportFormat::Plain
                | ExportFormat::Markdown
        );
        FormatControls {
            standalone: source_like,
            embed_resources: self.format == ExportFormat::Html,
            portable: supports_portable_directory(self.format),
        }
    }

    /// Effective `--standalone` flag.
    #[must_use]
    pub fn effective_standalone(&self) -> bool {
        !self.controls().standalone || self.standalone
    }

    /// Effective `--embed-resources` flag.
    #[must_use]
    pub fn effective_embed(&self) -> bool {
        self.controls().embed_resources
            && self.effective_standalone()
            && self.embed_resources
            && !self.effective_portable()
    }

    /// Effective portable directory mode.
    #[must_use]
    pub fn effective_portable(&self) -> bool {
        self.portable && self.controls().portable
    }
}

fn suggested_name(stem: &str, format: ExportFormat) -> String {
    if format == ExportFormat::Markdown {
        format!("{stem}.export.md")
    } else {
        format!("{stem}.{}", format.default_extension())
    }
}

/// Default suggested output path for a document in `directory` with `stem`.
#[must_use]
pub fn default_output(directory: &Path, stem: &str, options: &ExportOptions) -> PathBuf {
    if options.effective_portable() {
        directory.join(format!("{stem}-portable"))
    } else {
        directory.join(suggested_name(stem, options.format))
    }
}

/// Main document filename inside a portable export directory.
#[must_use]
pub fn portable_file_name(stem: &str, format: ExportFormat) -> String {
    suggested_name(stem, format)
}

/// Appends the format's extension unless `output` already carries a matching one.
#[must_use]
pub fn normalize_output(output: &Path, format: ExportFormat) -> PathBuf {
    let matches = output
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| ExportFormat::from_extension(extension) == Some(format));
    if matches {
        return output.to_path_buf();
    }
    let mut name = output.as_os_str().to_owned();
    name.push(".");
    name.push(format.default_extension());
    PathBuf::from(name)
}

/// Retargets `output` when switching from `old` format to `new` format.
#[must_use]
pub fn retarget_output(output: &Path, old: ExportFormat, new: ExportFormat) -> PathBuf {
    let had_old_extension = output
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| ExportFormat::from_extension(extension) == Some(old));
    let Some(stem) = output.file_stem().and_then(|stem| stem.to_str()) else {
        return output.to_path_buf();
    };
    if !had_old_extension {
        return output.to_path_buf();
    }
    let stem = if old == ExportFormat::Markdown {
        stem.strip_suffix(".export").unwrap_or(stem)
    } else {
        stem
    };
    output.with_file_name(suggested_name(stem, new))
}

/// Outcome of pre-flight inspecting a target output path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputCheck {
    /// Path does not exist yet.
    Free,
    /// Existing file would be replaced.
    Replaces,
    /// Path resolves to the source Markdown document.
    IsSource,
    /// Path points to an existing directory.
    IsDirectory,
    /// Portable output directory already exists with content or is a file.
    Occupied,
}

/// Checks single-file output safety against `source`.
#[must_use]
pub fn inspect_output(output: &Path, source: &Path) -> OutputCheck {
    if resolve_path(output) == resolve_path(source) {
        return OutputCheck::IsSource;
    }
    match std::fs::metadata(output) {
        Ok(meta) if meta.is_dir() => OutputCheck::IsDirectory,
        Ok(_) => OutputCheck::Replaces,
        Err(_) => OutputCheck::Free,
    }
}

/// Checks portable-directory output safety.
#[must_use]
pub fn inspect_portable_directory(output: &Path) -> OutputCheck {
    match pica_export::ensure_free(output) {
        Err(ExportError::OutputExists { .. }) => OutputCheck::Occupied,
        Ok(()) | Err(_) => OutputCheck::Free,
    }
}

fn resolve_path(path: &Path) -> PathBuf {
    if let Ok(real) = path.canonicalize() {
        return real;
    }
    match (
        path.parent().and_then(|dir| dir.canonicalize().ok()),
        path.file_name(),
    ) {
        (Some(dir), Some(name)) => dir.join(name),
        _ => path.to_path_buf(),
    }
}

/// Reason the active tab cannot be exported.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unavailable {
    /// No open workspace or no active tab.
    NoDocument,
    /// Active tab is a PDF.
    Pdf,
    /// Active tab is a non-Markdown resource.
    Resource,
    /// Active tab is the Settings page.
    Settings,
}

/// Structured export failure for UI presentation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// Stopped by the user.
    Cancelled,
    /// Exceeded timeout.
    Timeout,
    /// Bundled runtime unavailable or damaged.
    Runtime(String),
    /// Mermaid diagram error.
    Mermaid {
        /// Zero-based diagram index.
        index: usize,
        /// Renderer diagnostic.
        message: String,
    },
    /// Converter process exited unsuccessfully.
    Converter {
        /// Tool name (`pandoc` or `typst`).
        tool: &'static str,
        /// Exit code, if not terminated by signal.
        status: Option<i32>,
        /// Captured stderr output.
        stderr: String,
    },
    /// Output path resolves to source file.
    OutputIsSource,
    /// Output path is a directory.
    OutputIsDirectory,
    /// Portable output directory is occupied.
    OutputOccupied,
    /// Source document was closed before export started.
    DocumentClosed,
    /// Other failure detail.
    Other(String),
}

impl From<&ExportError> for Failure {
    fn from(error: &ExportError) -> Self {
        match error {
            ExportError::Cancelled => Self::Cancelled,
            ExportError::Timeout => Self::Timeout,
            ExportError::RuntimeUnavailable { detail } => Self::Runtime(detail.clone()),
            ExportError::OutputExists { .. } => Self::OutputOccupied,
            ExportError::Mermaid { index, message } => Self::Mermaid {
                index: *index,
                message: message.clone(),
            },
            ExportError::Failed {
                tool,
                status,
                stderr,
            } => Self::Converter {
                tool,
                status: *status,
                stderr: stderr.clone(),
            },
            other => Self::Other(other.to_string()),
        }
    }
}

/// Progress of the bundled runtime check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuntimeCheck {
    /// Verification is in progress.
    Checking,
    /// Verification completed.
    Done(RuntimeStatus),
}

/// Lifecycle of the current single-document export run.
#[derive(Clone, Debug)]
pub enum ExportRun {
    /// Idle or cleared.
    Idle,
    /// Export of `revision` is running.
    Running {
        /// Display name of exported document.
        name: String,
        /// Frozen revision captured at start.
        revision: Revision,
        /// Current pipeline stage.
        stage: ExportStage,
    },
    /// Last export succeeded.
    Succeeded(ExportReport),
    /// Pre-flight rejected the request.
    Rejected(Failure),
    /// Last export failed.
    Failed(Failure),
}

/// Reason starting an export is currently blocked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blocker {
    /// Active tab is not an exportable Markdown document.
    Target(Unavailable),
    /// Runtime verification is still running.
    Checking,
    /// Runtime is missing or invalid.
    Runtime,
    /// Another export is already running.
    Busy,
}

/// Generation-guarded state machine for one Export panel.
#[derive(Debug)]
pub struct ExportState {
    check_generation: u64,
    run_generation: u64,
    check: RuntimeCheck,
    run: ExportRun,
    cancel: Option<CancelToken>,
}

impl ExportState {
    /// Creates an initial state awaiting runtime verification.
    #[must_use]
    pub fn new() -> Self {
        Self {
            check_generation: 0,
            run_generation: 0,
            check: RuntimeCheck::Checking,
            run: ExportRun::Idle,
            cancel: None,
        }
    }

    /// Current runtime check state.
    #[must_use]
    pub fn check(&self) -> &RuntimeCheck {
        &self.check
    }

    /// Current export run state.
    #[must_use]
    pub fn run(&self) -> &ExportRun {
        &self.run
    }

    /// Whether an export is currently running.
    #[must_use]
    pub fn is_running(&self) -> bool {
        matches!(self.run, ExportRun::Running { .. })
    }

    /// Starts a runtime verification and returns its generation token.
    pub fn begin_check(&mut self) -> u64 {
        self.check_generation += 1;
        self.check = RuntimeCheck::Checking;
        self.check_generation
    }

    /// Commits a runtime verification result if `generation` is still current.
    pub fn finish_check(&mut self, generation: u64, status: RuntimeStatus) -> bool {
        if generation != self.check_generation {
            return false;
        }
        self.check = RuntimeCheck::Done(status);
        true
    }

    /// Begins one export run, returning its generation and cancel token.
    pub fn begin_run(&mut self, name: String, revision: Revision) -> Option<(u64, CancelToken)> {
        if self.is_running() {
            return None;
        }
        self.run_generation += 1;
        let cancel = CancelToken::new();
        self.cancel = Some(cancel.clone());
        self.run = ExportRun::Running {
            name,
            revision,
            stage: ExportStage::Preparing,
        };
        Some((self.run_generation, cancel))
    }

    /// Updates stage for `generation`; returns `false` if stale.
    pub fn set_stage(&mut self, generation: u64, new_stage: ExportStage) -> bool {
        match &mut self.run {
            ExportRun::Running { stage, .. } if generation == self.run_generation => {
                *stage = new_stage;
                true
            }
            _ => false,
        }
    }

    /// Completes run `generation`; returns `false` if stale.
    pub fn finish_run(
        &mut self,
        generation: u64,
        result: Result<ExportReport, ExportError>,
    ) -> bool {
        if generation != self.run_generation || !self.is_running() {
            return false;
        }
        self.cancel = None;
        self.run = match result {
            Ok(report) => ExportRun::Succeeded(report),
            Err(error) => ExportRun::Failed(Failure::from(&error)),
        };
        true
    }

    /// Signals cancellation to the running export, if any.
    pub fn cancel(&self) {
        if let Some(cancel) = &self.cancel {
            cancel.cancel();
        }
    }

    /// Records a pre-flight rejection when idle.
    pub fn reject(&mut self, failure: Failure) {
        if !self.is_running() {
            self.run = ExportRun::Rejected(failure);
        }
    }

    /// Clears a completed outcome while leaving running work untouched.
    pub fn clear_outcome(&mut self) {
        if !self.is_running() {
            self.run = ExportRun::Idle;
        }
    }

    /// Returns the reason export cannot start right now, if any.
    #[must_use]
    pub fn blocker(&self, target: Result<(), Unavailable>) -> Option<Blocker> {
        if let Err(reason) = target {
            return Some(Blocker::Target(reason));
        }
        if self.is_running() {
            return Some(Blocker::Busy);
        }
        match &self.check {
            RuntimeCheck::Checking => Some(Blocker::Checking),
            RuntimeCheck::Done(RuntimeStatus::Ready(_)) => None,
            RuntimeCheck::Done(_) => Some(Blocker::Runtime),
        }
    }
}

impl Default for ExportState {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retargets_and_protects_markdown_source_names() {
        let dir = Path::new("/tmp/notes");
        let opts = ExportOptions {
            format: ExportFormat::Markdown,
            ..ExportOptions::default()
        };
        let md_out = default_output(dir, "guide", &opts);
        assert_eq!(md_out, PathBuf::from("/tmp/notes/guide.export.md"));
        assert_eq!(
            retarget_output(&md_out, ExportFormat::Markdown, ExportFormat::Pdf),
            PathBuf::from("/tmp/notes/guide.pdf")
        );
    }
}
