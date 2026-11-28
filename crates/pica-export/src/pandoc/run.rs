//! Running an export.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use tempfile::TempPath;

use super::feed::{MAX_JSON_BYTES, write_json};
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

/// A successful export that has been written to a temporary sibling of its
/// target but has not been published yet.
///
/// Dropping this value without publishing it removes the temporary output.
#[derive(Debug)]
#[must_use = "dropping the staged export deletes its temporary output"]
pub struct StagedExport {
    temp: TempPath,
    output: PathBuf,
}

impl StagedExport {
    /// Returns the staged byte length without publishing the output.
    ///
    /// # Errors
    ///
    /// Returns [`ExportError::Io`] if the temporary file cannot be inspected.
    pub fn byte_len(&self) -> Result<u64, ExportError> {
        std::fs::metadata(&self.temp)
            .map(|metadata| metadata.len())
            .map_err(|error| ExportError::io("inspecting the staged export", error))
    }

    /// Publishes the export, atomically replacing the target if it exists.
    ///
    /// # Errors
    ///
    /// Returns [`ExportError::Io`] if the temporary output cannot be moved to
    /// the target. The temporary output is removed on failure.
    pub fn publish(self) -> Result<(), ExportError> {
        let Self { temp, output } = self;
        temp.persist(&output).map(|_| ()).map_err(|error| {
            ExportError::io(
                format!("moving the result to {}", output.display()),
                error.error,
            )
        })
    }

    /// Publishes the export without replacing an existing target.
    ///
    /// # Errors
    ///
    /// Returns [`ExportError::OutputExists`] if the target already exists, or
    /// [`ExportError::Io`] if publication fails for another reason. The
    /// temporary output is removed on failure.
    pub fn publish_new(self) -> Result<(), ExportError> {
        let Self { temp, output } = self;
        temp.persist_noclobber(&output)
            .map(|_| ())
            .map_err(|error| {
                if error.error.kind() == std::io::ErrorKind::AlreadyExists {
                    ExportError::OutputExists {
                        path: output.clone(),
                    }
                } else {
                    ExportError::io(
                        format!("moving the result to {}", output.display()),
                        error.error,
                    )
                }
            })
    }
}

/// Creates a sibling of `output` with the same extension (pandoc picks PDF
/// output by extension) and a name unique to this export.
fn temp_file(output: &Path) -> Result<TempPath, ExportError> {
    let name = output.file_name().unwrap_or_else(|| OsStr::new("export"));
    let unique = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let prefix = format!(".pica-{}-{unique}-", std::process::id());
    let parent = output
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let temp = tempfile::Builder::new()
        .prefix(&prefix)
        .suffix(name)
        .tempfile_in(parent)
        .map_err(|error| {
            ExportError::io(
                format!("creating a temporary output next to {}", output.display()),
                error,
            )
        })?
        .into_temp_path();
    // Pandoc must create the output itself. Keeping an empty pre-created file
    // would make a successful process that never wrote look like an empty export.
    std::fs::remove_file(&temp).map_err(|error| {
        ExportError::io(
            format!("preparing a temporary output next to {}", output.display()),
            error,
        )
    })?;
    Ok(temp)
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

/// Runs `pandoc --from=json` on the document and stages the result next to
/// `request.output` without publishing it.
///
/// Pandoc is started from an argument array (no shell). It writes to a
/// temporary file next to the output; after a failure, timeout or cancellation
/// the output is untouched and no temporary file is left. `--pdf-engine` is
/// passed for [`ExportFormat::Pdf`] only.
///
/// # Errors
///
/// [`ExportError::NoPdfEngine`] for PDF output without an engine (before
/// anything is started), [`ExportError::Cancelled`], [`ExportError::Timeout`],
/// [`ExportError::Failed`] with pandoc's standard error, and
/// [`ExportError::Io`].
pub fn stage_export(
    pandoc: &PandocInfo,
    request: &ExportRequest<'_>,
) -> Result<StagedExport, ExportError> {
    if request.format == ExportFormat::Pdf && request.pdf_engine.is_none() {
        return Err(ExportError::NoPdfEngine);
    }
    if request.cancel.is_some_and(CancelToken::is_cancelled) {
        return Err(ExportError::Cancelled);
    }
    let temp = temp_file(request.output)?;
    let args = arguments(request, &temp)?;
    let captured = run(&Job {
        program: &pandoc.path,
        args: &args,
        stdin: Some(&|out| write_json(request.document.as_value(), out, MAX_JSON_BYTES)),
        timeout: request.timeout,
        cancel: request.cancel,
    })?;
    if !captured.status.success() {
        return Err(ExportError::Failed {
            status: captured.status.code(),
            stderr: String::from_utf8_lossy(&captured.stderr).into_owned(),
        });
    }
    let metadata = std::fs::metadata(&temp)
        .map_err(|error| ExportError::io("pandoc did not create its temporary output", error))?;
    if !metadata.is_file() {
        return Err(ExportError::io(
            "pandoc did not create a regular temporary output",
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "temporary output is not a file",
            ),
        ));
    }
    Ok(StagedExport {
        temp,
        output: request.output.to_path_buf(),
    })
}

/// Runs `pandoc --from=json` on the document and writes the result to
/// `request.output`, atomically replacing an existing output on success.
///
/// See [`stage_export`] for process execution, cancellation, and temporary
/// output handling.
///
/// # Errors
///
/// Returns any error from [`stage_export`], or [`ExportError::Io`] if the
/// successful temporary output cannot be published.
pub fn run_export(pandoc: &PandocInfo, request: &ExportRequest<'_>) -> Result<(), ExportError> {
    stage_export(pandoc, request).and_then(StagedExport::publish)
}
