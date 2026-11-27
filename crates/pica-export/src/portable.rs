//! The portable directory strategy: the document and every local resource it
//! uses, in one directory that can be moved anywhere.
//!
//! ```text
//! chosen-output/
//! ├─ document.html        (or .md, .tex, .typ)
//! └─ assets/
//!    ├─ pica-<hash>.png
//!    └─ pica-<hash>.mp4
//! ```
//!
//! Resources are found on the Pandoc JSON AST (never by scanning Markdown),
//! copied once per unique content under a name derived from their SHA-256, and
//! the AST's destinations are rewritten to `assets/<name>`. Everything is built
//! in a staging directory next to the output and renamed into place at the end,
//! so a failure or cancellation leaves nothing behind and an existing
//! non-empty directory is never merged into.

use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};

use pica_media::{
    CopyError, MAX_AUDIO_BYTES, MAX_IMAGE_BYTES, MAX_VIDEO_BYTES, MediaKind, copy_hashed,
    mark_process_start, sweep_stale_staging,
};
use tempfile::TempDir;

use crate::assets::{ExportTheme, render_mermaids};
use crate::ast::{AstOptions, ImagePolicy, MermaidPolicy, PandocDocument, to_pandoc};
use crate::environment::PandocEnvironment;
use crate::error::ExportError;
use crate::job::{ExportJob, ExportReport, ExportStage};
use crate::materialize::{GENERATED_PREFIX, Materializer, rewrite_images};
use crate::pandoc::{CancelToken, ExportFormat, ExportRequest, PandocInfo};

/// The directory inside the output that holds the resources.
pub const ASSETS_DIRECTORY: &str = "assets";
const STAGING_PREFIX: &str = ".pica-export-";
/// Length in hex digits of the content hash in a resource's name.
const HASH_DIGITS: usize = 32;

/// How an export lays out its output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OutputLayout {
    /// One file; resources are embedded or dropped (the default).
    SingleFile,
    /// A directory with the document and its resources. `ExportJob::output`
    /// names the directory.
    PortableDirectory {
        /// The document's file name inside the directory, for example
        /// `笔记.html`.
        file_name: String,
        /// Local resources must be inside this directory (normally the
        /// workspace root); the document's directory must be inside it too.
        resource_root: PathBuf,
    },
}

/// Whether `format` has a portable directory form: the formats whose output
/// refers to other files. Container formats (PDF, DOCX, EPUB, ODT, PPTX, RTF)
/// stay single files that embed what they can.
#[must_use]
pub fn supports_portable_directory(format: ExportFormat) -> bool {
    matches!(
        format,
        ExportFormat::Html | ExportFormat::Markdown | ExportFormat::Latex | ExportFormat::Typst
    )
}

/// An extension safe to put in a file name: short, ASCII alphanumeric, lower
/// case; `bin` when the source has none.
pub(crate) fn safe_extension(path: &Path) -> String {
    path.extension()
        .and_then(|extension| extension.to_str())
        .filter(|extension| {
            !extension.is_empty()
                && extension.len() <= 8
                && extension.bytes().all(|byte| byte.is_ascii_alphanumeric())
        })
        .map_or_else(|| "bin".to_owned(), str::to_ascii_lowercase)
}

/// Copies resources into `<stage>/assets` under their content-hash names.
pub(crate) struct PortableStore {
    assets: PathBuf,
    cancel: CancelToken,
    placed: HashMap<PathBuf, String>,
    names: HashSet<String>,
    parts: usize,
}

impl PortableStore {
    pub(crate) fn new(stage: &Path, cancel: &CancelToken) -> Self {
        Self {
            assets: stage.join(ASSETS_DIRECTORY),
            cancel: cancel.clone(),
            placed: HashMap::new(),
            names: HashSet::new(),
            parts: 0,
        }
    }

    /// How many distinct files were written.
    pub(crate) fn written(&self) -> usize {
        self.names.len()
    }

    /// Copies `real` once and returns its relative URL, `assets/pica-<hash>.<ext>`;
    /// `None` when it exceeds the budget of its kind.
    pub(crate) fn place(
        &mut self,
        real: &Path,
        kind: Option<MediaKind>,
    ) -> Result<Option<String>, ExportError> {
        if let Some(url) = self.placed.get(real) {
            return Ok(Some(url.clone()));
        }
        self.check_cancel()?;
        let io =
            |context: &str, error| ExportError::io(format!("{context} {}", real.display()), error);
        let mut input = File::open(real).map_err(|error| io("opening", error))?;
        let length = input
            .metadata()
            .map_err(|error| io("inspecting", error))?
            .len();
        let budget = match kind {
            Some(MediaKind::Audio) => MAX_AUDIO_BYTES,
            Some(MediaKind::Video) => MAX_VIDEO_BYTES,
            Some(MediaKind::Image) | None => MAX_IMAGE_BYTES,
        };
        if length > budget {
            return Ok(None);
        }
        std::fs::create_dir_all(&self.assets)
            .map_err(|error| ExportError::io("creating the assets directory", error))?;
        self.parts += 1;
        let part = self.assets.join(format!(".pica-part-{}", self.parts));
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&part)
            .map_err(|error| ExportError::io("staging a resource", error))?;
        let cancel = self.cancel.clone();
        let result = copy_hashed(
            &mut input,
            &mut output,
            budget,
            &|| cancel.is_cancelled(),
            &mut |_| {},
        );
        drop(output);
        let copied = match result {
            Ok(copied) if copied.bytes == length => copied,
            Ok(_) => {
                let _ = std::fs::remove_file(&part);
                return Err(ExportError::io(
                    format!("copying {}", real.display()),
                    std::io::Error::other("the file changed while it was being exported"),
                ));
            }
            Err(error) => {
                // Never leave a partial file where the stage could publish it.
                let _ = std::fs::remove_file(&part);
                return match error {
                    CopyError::TooLarge(_) => Ok(None),
                    CopyError::Cancelled => Err(ExportError::Cancelled),
                    CopyError::Read(error) => Err(io("reading", error)),
                    CopyError::Write(error) => Err(ExportError::io("staging a resource", error)),
                };
            }
        };
        let digest = copied.digest;
        let name = format!("pica-{}.{}", &digest[..HASH_DIGITS], safe_extension(real));
        if self.names.insert(name.clone()) {
            std::fs::rename(&part, self.assets.join(&name))
                .map_err(|error| ExportError::io("placing a resource", error))?;
        } else {
            std::fs::remove_file(&part)
                .map_err(|error| ExportError::io("removing a duplicate resource", error))?;
        }
        let url = format!("{ASSETS_DIRECTORY}/{name}");
        self.placed.insert(real.to_path_buf(), url.clone());
        Ok(Some(url))
    }

    fn check_cancel(&self) -> Result<(), ExportError> {
        if self.cancel.is_cancelled() {
            Err(ExportError::Cancelled)
        } else {
            Ok(())
        }
    }
}

/// The AST of a portable export with its resources already in the stage.
pub(crate) struct PreparedPortable {
    pub document: PandocDocument,
    /// Stylesheet URLs relative to the output directory.
    pub stylesheets: Vec<PathBuf>,
    /// Local targets that could not be exported, as written.
    pub skipped: Vec<String>,
    /// Distinct files in `assets/`.
    pub assets: usize,
}

/// Builds the AST and copies its resources into `stage/assets`.
pub(crate) fn prepare_portable(
    job: &ExportJob,
    cancel: &CancelToken,
    resource_root: &Path,
    stage: &Path,
) -> Result<PreparedPortable, ExportError> {
    let (tree, source) = (&job.tree, &job.source);
    let format = job.format;
    if !supports_portable_directory(format) {
        return Err(ExportError::invalid_argument(
            "a portable directory is available for HTML, Markdown, LaTeX and Typst only",
        ));
    }
    let generated =
        TempDir::new().map_err(|error| ExportError::io("creating the diagram directory", error))?;
    std::fs::create_dir(
        generated
            .path()
            .join(GENERATED_PREFIX.trim_end_matches('/')),
    )
    .map_err(|error| ExportError::io("creating the diagram directory", error))?;
    let html = format == ExportFormat::Html;
    let mermaid = if html {
        MermaidPolicy::Svg
    } else {
        MermaidPolicy::Code
    };
    let mut document = to_pandoc(
        tree,
        source,
        &AstOptions {
            mermaid,
            images: ImagePolicy::WorkspaceRelative,
            ..AstOptions::default()
        },
    );
    render_mermaids(tree, source, generated.path(), mermaid, job.theme.mermaid())?;
    let store = PortableStore::new(stage, cancel);
    let mut images = Materializer::portable(
        &job.document_dir,
        resource_root,
        generated.path(),
        store,
        html,
    )?;
    rewrite_images(document.as_value_mut(), &mut images)?;
    let mut stylesheets = Vec::new();
    if html {
        stylesheets.push(place_stylesheet(&mut images, generated.path(), job.theme)?);
    }
    Ok(PreparedPortable {
        document,
        stylesheets,
        skipped: images.skipped().to_vec(),
        assets: images.assets_written(),
    })
}

fn place_stylesheet(
    images: &mut Materializer,
    generated: &Path,
    theme: ExportTheme,
) -> Result<PathBuf, ExportError> {
    let path = generated.join("pica-theme.css");
    std::fs::write(&path, theme.css())
        .map_err(|error| ExportError::io("writing the export theme", error))?;
    images
        .place_asset(&path)?
        .map(PathBuf::from)
        .ok_or_else(|| ExportError::invalid_argument("the export theme is too large"))
}

impl ExportJob {
    /// Runs a portable directory export: stage, convert, then rename the
    /// stage to `self.output`. Nothing is left behind on failure.
    pub(crate) fn run_portable(
        &self,
        target: &PortableTarget<'_>,
        environment: &dyn PandocEnvironment,
        pandoc: &PandocInfo,
        cancel: &CancelToken,
        progress: &mut dyn FnMut(ExportStage),
    ) -> Result<ExportReport, ExportError> {
        validate_file_name(target.file_name)?;
        ensure_free(&self.output)?;
        let parent = self
            .output
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        mark_process_start();
        sweep_stale_staging(parent, &is_export_staging);
        let stage = tempfile::Builder::new()
            .prefix(STAGING_PREFIX)
            .tempdir_in(parent)
            .map_err(|error| ExportError::io("creating the staging directory", error))?;
        progress(ExportStage::Preparing);
        let prepared = prepare_portable(self, cancel, target.resource_root, stage.path())?;
        if cancel.is_cancelled() {
            return Err(ExportError::Cancelled);
        }
        progress(ExportStage::Converting);
        let document = stage.path().join(target.file_name);
        environment.run(
            pandoc,
            &ExportRequest {
                document: &prepared.document,
                format: self.format,
                output: &document,
                standalone: self.standalone,
                resource_paths: &[stage.path().to_path_buf()],
                stylesheets: &prepared.stylesheets,
                embed_resources: false,
                pdf_engine: None,
                metadata: &[],
                timeout: self.timeout,
                cancel: Some(cancel),
            },
        )?;
        if cancel.is_cancelled() {
            return Err(ExportError::Cancelled);
        }
        let bytes = directory_size(stage.path())?;
        publish(stage.path(), &self.output)?;
        Ok(ExportReport {
            output: self.output.clone(),
            revision: self.revision,
            bytes,
            portable: true,
            assets: prepared.assets,
            skipped: prepared.skipped,
        })
    }
}

/// What a portable run needs beyond the job.
pub(crate) struct PortableTarget<'a> {
    pub file_name: &'a str,
    pub resource_root: &'a Path,
}

/// A staging directory this module creates next to an output: the prefix plus
/// the six random characters `tempfile` appends.
fn is_export_staging(name: &str) -> bool {
    name.strip_prefix(STAGING_PREFIX).is_some_and(|rest| {
        rest.len() == 6 && rest.bytes().all(|byte| byte.is_ascii_alphanumeric())
    })
}

/// A plain, single-component file name.
fn validate_file_name(name: &str) -> Result<(), ExportError> {
    let plain = !name.is_empty()
        && name.len() <= 255
        && !name.contains(['/', '\\', '\0'])
        && !name.chars().any(char::is_control)
        && !matches!(name, "." | "..");
    if plain {
        Ok(())
    } else {
        Err(ExportError::invalid_argument(
            "the document file name must be a plain file name",
        ))
    }
}

/// The output may be absent or an empty directory; anything else would be
/// merged into or overwritten.
///
/// # Errors
///
/// [`ExportError::OutputExists`] for a file or a non-empty directory, or the
/// I/O error of inspecting it.
pub fn ensure_free(output: &Path) -> Result<(), ExportError> {
    match std::fs::symlink_metadata(output) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(ExportError::io("inspecting the output directory", error)),
        Ok(metadata) if metadata.is_dir() => {
            let empty = std::fs::read_dir(output)
                .map_err(|error| ExportError::io("inspecting the output directory", error))?
                .next()
                .is_none();
            if empty {
                Ok(())
            } else {
                Err(ExportError::OutputExists {
                    path: output.to_path_buf(),
                })
            }
        }
        Ok(_) => Err(ExportError::OutputExists {
            path: output.to_path_buf(),
        }),
    }
}

/// Moves the finished stage to `output`, replacing only an empty directory.
fn publish(stage: &Path, output: &Path) -> Result<(), ExportError> {
    ensure_free(output)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(stage, std::fs::Permissions::from_mode(0o755))
            .map_err(|error| ExportError::io("setting the output permissions", error))?;
    }
    if output.is_dir() {
        std::fs::remove_dir(output)
            .map_err(|error| ExportError::io("replacing the empty output directory", error))?;
    }
    std::fs::rename(stage, output).map_err(|error| {
        ExportError::io(format!("moving the export to {}", output.display()), error)
    })
}

fn directory_size(directory: &Path) -> Result<u64, ExportError> {
    let io = |error| ExportError::io("measuring the export", error);
    let mut total = 0;
    for entry in std::fs::read_dir(directory).map_err(io)? {
        let entry = entry.map_err(io)?;
        let metadata = entry.metadata().map_err(io)?;
        total += if metadata.is_dir() {
            directory_size(&entry.path())?
        } else {
            metadata.len()
        };
    }
    Ok(total)
}
