//! Running an export.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use tempfile::TempPath;

use super::args::{TypstPaths, pandoc_args, typst_args};
use super::feed::{MAX_JSON_BYTES, write_json};
use super::format::ExportFormat;
use crate::ast::PandocDocument;
use crate::error::ExportError;
use crate::process::{Job, run};
use crate::runtime::sandbox::PrivateWorld;
use crate::runtime::{ReadyRuntime, ToolInfo};

/// The Typst source Pandoc writes inside the compile root.
const TYPST_SOURCE: &str = "pica-document.typ";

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
    /// The private directory holding every file a PDF may read (copied
    /// images, generated diagrams); it becomes Typst's `--root`. `None`
    /// compiles in an empty directory. Used for [`ExportFormat::Pdf`] only.
    pub staging_root: Option<&'a Path>,
    /// Metadata passed as `--metadata=key=value`.
    pub metadata: &'a [(String, String)],
    /// How long the whole conversion (both stages of a PDF) may run before
    /// its processes are killed.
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

/// Runs one bundled tool to completion in the private world.
fn run_tool(
    world: &PrivateWorld,
    tool: &ToolInfo,
    name: &'static str,
    args: &[OsString],
    request: &ExportRequest<'_>,
    started: Instant,
    stdin: Option<&crate::process::Feed<'_>>,
) -> Result<(), ExportError> {
    let tool_dir = tool
        .path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default();
    let captured = run(&Job {
        program: &tool.path,
        args,
        env: &world.environment(&tool_dir, name == "typst"),
        current_dir: &world.work_dir(),
        stdin,
        timeout: request.timeout.saturating_sub(started.elapsed()),
        cancel: request.cancel,
    })?;
    if captured.status.success() {
        Ok(())
    } else {
        Err(ExportError::Failed {
            tool: name,
            status: captured.status.code(),
            stderr: String::from_utf8_lossy(&captured.stderr).into_owned(),
        })
    }
}

/// Runs the bundled Pandoc on the document, writing `output`.
fn run_pandoc(
    runtime: &ReadyRuntime,
    world: &PrivateWorld,
    request: &ExportRequest<'_>,
    output: &Path,
    started: Instant,
) -> Result<(), ExportError> {
    let args = pandoc_args(runtime, request, output)?;
    run_tool(
        world,
        runtime.pandoc(),
        "pandoc",
        &args,
        request,
        started,
        Some(&|out| write_json(request.document.as_value(), out, MAX_JSON_BYTES)),
    )
}

/// The largest Typst source scanned for package imports.
const MAX_TYPST_SOURCE_BYTES: u64 = 256 * 1024 * 1024;

/// Refuses a Typst source that imports or includes a package (`"@preview/…"`).
/// A raw `{=typst}` block can inject one, and packages are never fetched or
/// installed; the dead proxy in the child's environment is a second barrier.
fn refuse_package_imports(source: &Path) -> Result<(), ExportError> {
    let io = |error| ExportError::io("checking the Typst source", error);
    let length = std::fs::metadata(source).map_err(io)?.len();
    if length > MAX_TYPST_SOURCE_BYTES {
        return Err(ExportError::invalid_argument(
            "the Typst source is too large to check",
        ));
    }
    let text = String::from_utf8_lossy(&std::fs::read(source).map_err(io)?).into_owned();
    if imports_a_package(&text) {
        return Err(ExportError::Failed {
            tool: "typst",
            status: None,
            stderr: "the document imports a Typst package (\"@…\"); packages are never \
                     downloaded or installed, so the PDF was not produced"
                .to_owned(),
        });
    }
    Ok(())
}

/// Whether `text` has an `import "@…"` or `include "@…"`.
fn imports_a_package(text: &str) -> bool {
    text.match_indices("\"@").any(|(at, _)| {
        let before = text.get(..at).unwrap_or_default().trim_end();
        before.ends_with("import") || before.ends_with("include")
    })
}

/// PDF in two stages: Pandoc writes Typst source into the compile root, then
/// the bundled Typst compiles it with the bundled fonts only.
fn run_pdf(
    runtime: &ReadyRuntime,
    world: &PrivateWorld,
    request: &ExportRequest<'_>,
    temp: &Path,
    started: Instant,
) -> Result<(), ExportError> {
    let empty_root = world.empty_root();
    let root = request.staging_root.unwrap_or(&empty_root);
    let input = root.join(TYPST_SOURCE);
    run_pandoc(runtime, world, request, &input, started)?;
    refuse_package_imports(&input)?;
    let args = typst_args(
        runtime,
        &TypstPaths {
            root,
            input: &input,
            output: temp,
            packages: &world.package_dir(),
            package_cache: &world.package_cache_dir(),
        },
    );
    run_tool(
        world,
        runtime.typst(),
        "typst",
        &args,
        request,
        started,
        None,
    )
}

/// Runs the bundled converters on the document and stages the result next to
/// `request.output` without publishing it.
///
/// Pandoc (and for PDF, Typst) is started from an argument array with an empty
/// environment, a private home and an empty working directory; no shell is
/// involved. The result is written to a temporary file next to the output;
/// after a failure, timeout or cancellation the output is untouched and no
/// temporary file is left. `request.timeout` bounds both PDF stages together.
///
/// # Errors
///
/// [`ExportError::Cancelled`], [`ExportError::Timeout`],
/// [`ExportError::Failed`] with the failing tool's standard error,
/// [`ExportError::RuntimeUnavailable`] if a bundled tool vanished, and
/// [`ExportError::Io`].
pub fn stage_export(
    runtime: &ReadyRuntime,
    request: &ExportRequest<'_>,
) -> Result<StagedExport, ExportError> {
    if request.cancel.is_some_and(CancelToken::is_cancelled) {
        return Err(ExportError::Cancelled);
    }
    let started = Instant::now();
    let world = PrivateWorld::new()?;
    let temp = temp_file(request.output)?;
    if request.format == ExportFormat::Pdf {
        run_pdf(runtime, &world, request, &temp, started)?;
    } else {
        run_pandoc(runtime, &world, request, &temp, started)?;
    }
    let metadata = std::fs::metadata(&temp).map_err(|error| {
        ExportError::io("the converter did not create its temporary output", error)
    })?;
    if !metadata.is_file() {
        return Err(ExportError::io(
            "the converter did not create a regular temporary output",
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

/// Runs the bundled converters on the document and writes the result to
/// `request.output`, atomically replacing an existing output on success.
///
/// See [`stage_export`] for process execution, cancellation, and temporary
/// output handling.
///
/// # Errors
///
/// Returns any error from [`stage_export`], or [`ExportError::Io`] if the
/// successful temporary output cannot be published.
pub fn run_export(runtime: &ReadyRuntime, request: &ExportRequest<'_>) -> Result<(), ExportError> {
    stage_export(runtime, request).and_then(StagedExport::publish)
}

#[cfg(test)]
mod tests {
    use super::imports_a_package;

    #[test]
    fn package_imports_are_found_and_plain_text_is_not() {
        for bad in [
            "#import \"@preview/cetz:0.3.0\": canvas",
            "#include   \"@local/x:1.0.0\"",
            "#let x = 1\n#import\n\"@preview/a:1\"",
        ] {
            assert!(imports_a_package(bad), "{bad}");
        }
        for fine in [
            "he said \"@mention\" loudly",
            "#import \"lib.typ\": x",
            "\\#import \"a.typ\"",
            "email: \"@\"",
        ] {
            assert!(!imports_a_package(fine), "{fine}");
        }
    }
}
