//! Running an export.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use super::format::{ExportFormat, PdfEngine};
use super::probe::PandocInfo;
use super::process::{Job, run};
use crate::ast::PandocDocument;
use crate::error::ExportError;

/// Distinguishes temporary files of exports started in the same process.
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// A shared flag that cancels a running export. Cloning is cheap; all clones
/// refer to the same flag.
#[derive(Clone, Debug, Default)]
pub struct CancelToken {
    flag: Arc<AtomicBool>,
}

impl CancelToken {
    /// Creates a token that is not cancelled.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Cancels every export that watches this token.
    pub fn cancel(&self) {
        self.flag.store(true, Ordering::Release);
    }

    /// Returns `true` once [`cancel`](Self::cancel) was called.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::Acquire)
    }
}

/// One export to run.
#[derive(Clone, Copy, Debug)]
pub struct ExportRequest<'a> {
    /// The document, fed to pandoc as JSON.
    pub document: &'a PandocDocument,
    /// The output format.
    pub format: ExportFormat,
    /// The file to write. It only changes when the export succeeds.
    pub output: &'a Path,
    /// Produce a complete document (`--standalone`).
    pub standalone: bool,
    /// Directories pandoc searches for resources such as images.
    pub resource_paths: &'a [PathBuf],
    /// Task-owned stylesheets passed as `--css` (normally HTML only).
    pub stylesheets: &'a [PathBuf],
    /// Embed resources into a standalone output instead of linking temp files.
    pub embed_resources: bool,
    /// The PDF engine; used for [`ExportFormat::Pdf`] only.
    pub pdf_engine: Option<PdfEngine>,
    /// Metadata passed as `--metadata=key=value`.
    pub metadata: &'a [(String, String)],
    /// How long pandoc may run before it is killed.
    pub timeout: Duration,
    /// Cancels the export when set.
    pub cancel: Option<&'a CancelToken>,
}

/// Removes the temporary output file unless it was moved into place.
struct TempFile {
    path: PathBuf,
    keep: bool,
}

impl Drop for TempFile {
    fn drop(&mut self) {
        if !self.keep {
            // Pandoc may never have created it.
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// A sibling of `output` with the same extension (pandoc picks PDF output by
/// extension) and a name unique to this export.
fn temp_path(output: &Path) -> PathBuf {
    let name = output.file_name().map_or_else(
        || "export".to_owned(),
        |name| name.to_string_lossy().into_owned(),
    );
    let unique = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp_name = format!(".pica-{}-{unique}.{name}", std::process::id());
    output.with_file_name(temp_name)
}

fn arguments(request: &ExportRequest<'_>, temp: &Path) -> Result<Vec<OsString>, ExportError> {
    let mut args: Vec<OsString> = vec![
        "--from=json".into(),
        format!("--to={}", request.format.as_pandoc_writer()).into(),
    ];
    let mut output = OsString::from("--output=");
    output.push(temp);
    args.push(output);
    if request.standalone {
        args.push("--standalone".into());
    }
    if !request.resource_paths.is_empty() {
        let joined = std::env::join_paths(request.resource_paths)
            .map_err(|error| ExportError::invalid_argument(error.to_string()))?;
        let mut argument = OsString::from("--resource-path=");
        argument.push(joined);
        args.push(argument);
    }
    if let (ExportFormat::Pdf, Some(engine)) = (request.format, request.pdf_engine) {
        args.push(format!("--pdf-engine={}", engine.executable_name()).into());
    }
    for stylesheet in request.stylesheets {
        let mut argument = OsString::from("--css=");
        argument.push(stylesheet);
        args.push(argument);
    }
    if request.embed_resources {
        args.push("--embed-resources".into());
    }
    for (key, value) in request.metadata {
        if key.is_empty() || key.contains('=') {
            return Err(ExportError::invalid_argument(format!(
                "metadata key {key:?} is empty or contains '='"
            )));
        }
        args.push(format!("--metadata={key}={value}").into());
    }
    Ok(args)
}

/// Runs `pandoc --from=json` on the document and writes the result to
/// `request.output`.
///
/// Pandoc is started from an argument array (no shell). It writes to a
/// temporary file next to the output, which replaces the output only when
/// pandoc succeeds; after a failure, timeout or cancellation the output is
/// untouched and no temporary file is left. `--pdf-engine` is passed for
/// [`ExportFormat::Pdf`] only.
///
/// # Errors
///
/// [`ExportError::NoPdfEngine`] for PDF output without an engine (before
/// anything is started), [`ExportError::Cancelled`], [`ExportError::Timeout`],
/// [`ExportError::Failed`] with pandoc's standard error, and
/// [`ExportError::Io`].
pub fn run_export(pandoc: &PandocInfo, request: &ExportRequest<'_>) -> Result<(), ExportError> {
    if request.format == ExportFormat::Pdf && request.pdf_engine.is_none() {
        return Err(ExportError::NoPdfEngine);
    }
    if request.cancel.is_some_and(CancelToken::is_cancelled) {
        return Err(ExportError::Cancelled);
    }
    let temp = TempFile {
        path: temp_path(request.output),
        keep: false,
    };
    let args = arguments(request, &temp.path)?;
    let mut temp = temp;
    let captured = run(&Job {
        program: &pandoc.path,
        args: &args,
        stdin: Some(request.document.to_json().into_bytes()),
        timeout: request.timeout,
        cancel: request.cancel,
    })?;
    if !captured.status.success() {
        return Err(ExportError::Failed {
            status: captured.status.code(),
            stderr: String::from_utf8_lossy(&captured.stderr).into_owned(),
        });
    }
    std::fs::rename(&temp.path, request.output).map_err(|error| {
        ExportError::io(
            format!("moving the result to {}", request.output.display()),
            error,
        )
    })?;
    temp.keep = true;
    Ok(())
}
