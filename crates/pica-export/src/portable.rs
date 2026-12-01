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
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use pica_buffer::Rope;
use pica_markdown::SyntaxTree;
use pica_media::{CopyError, MediaKind, copy_hashed, mark_process_start, sweep_stale_staging};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

use crate::assets::ExportTheme;
use crate::ast::{AstOptions, ImagePolicy, MermaidPolicy, PandocDocument, to_pandoc};
use crate::budget::Budget;
use crate::environment::ExportEnvironment;
use crate::error::ExportError;
use crate::job::{ExportJob, ExportReport, ExportStage};
use crate::materialize::{GENERATED_PREFIX, Materializer, rewrite_images};
use crate::mermaid::{render_mermaid_assets, render_mermaids};
use crate::pandoc::{CancelToken, ExportFormat, ExportRequest};
use crate::runtime::ReadyRuntime;

/// The directory inside the output that holds the resources.
pub const ASSETS_DIRECTORY: &str = "assets";
pub(crate) const STAGING_PREFIX: &str = ".pica-export-";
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
    assets: Option<PathBuf>,
    /// Written before `assets/` in every URL: `../` for a page in a folder.
    prefix: String,
    budget: Budget,
    placed: HashMap<PathBuf, String>,
    names: HashSet<String>,
    parts: usize,
}

impl PortableStore {
    pub(crate) fn new(stage: Option<&Path>, budget: &Budget, prefix: &str) -> Self {
        Self {
            assets: stage.map(|stage| stage.join(ASSETS_DIRECTORY)),
            prefix: prefix.to_owned(),
            budget: budget.clone(),
            placed: HashMap::new(),
            names: HashSet::new(),
            parts: 0,
        }
    }

    /// How many distinct files were written.
    pub(crate) fn written(&self) -> usize {
        self.names.len()
    }

    pub(crate) fn names(&self) -> impl Iterator<Item = &str> {
        self.names.iter().map(String::as_str)
    }

    /// The planned name of a generated asset, without retaining its bytes.
    pub(crate) fn asset_name(filename: &str, bytes: &[u8]) -> String {
        let digest: String = Sha256::digest(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        Self::content_name(Path::new(filename), &digest)
    }

    fn content_name(path: &Path, digest: &str) -> String {
        format!("pica-{}.{}", &digest[..HASH_DIGITS], safe_extension(path))
    }

    pub(crate) fn record_name(&mut self, name: String) -> String {
        let url = format!("{}{ASSETS_DIRECTORY}/{name}", self.prefix);
        self.names.insert(name);
        url
    }

    fn open_part(&mut self) -> Result<Option<(PathBuf, File)>, ExportError> {
        let Some(assets) = &self.assets else {
            return Ok(None);
        };
        std::fs::create_dir_all(assets)
            .map_err(|error| ExportError::io("creating the assets directory", error))?;
        self.parts += 1;
        let part = assets.join(format!(".pica-part-{}", self.parts));
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&part)
            .map_err(|error| ExportError::io("staging a resource", error))?;
        Ok(Some((part, file)))
    }

    /// Copies `real` once and returns its relative URL, `<prefix>assets/pica-<hash>.<ext>`;
    /// `None` when it exceeds the budget of its kind.
    pub(crate) fn place(
        &mut self,
        real: &Path,
        kind: Option<MediaKind>,
    ) -> Result<Option<String>, ExportError> {
        if let Some(url) = self.placed.get(real) {
            return Ok(Some(url.clone()));
        }
        self.budget.check()?;
        let io =
            |context: &str, error| ExportError::io(format!("{context} {}", real.display()), error);
        let mut input = File::open(real).map_err(|error| io("opening", error))?;
        let length = input
            .metadata()
            .map_err(|error| io("inspecting", error))?
            .len();
        let budget = kind.unwrap_or(MediaKind::Image).max_copy_bytes();
        if length > budget {
            return Ok(None);
        }
        let mut part = self.open_part()?;
        let limits = self.budget.clone();
        let mut sink = io::sink();
        let mut output: &mut dyn Write = match part.as_mut() {
            None => &mut sink,
            Some((_, output)) => output,
        };
        let result = copy_hashed(
            &mut input,
            &mut output,
            budget,
            &|| limits.check().is_err(),
            &mut |_| {},
        );
        let part = part.map(|(path, _)| path);
        let remove_part = || {
            if let Some(part) = &part {
                let _ = std::fs::remove_file(part);
            }
        };
        let copied = match result {
            Ok(copied) if copied.bytes == length => copied,
            Ok(_) => {
                remove_part();
                return Err(ExportError::io(
                    format!("copying {}", real.display()),
                    std::io::Error::other("the file changed while it was being exported"),
                ));
            }
            Err(error) => {
                // Never leave a partial file where the stage could publish it.
                remove_part();
                return match error {
                    CopyError::TooLarge(_) => Ok(None),
                    CopyError::Cancelled => {
                        Err(limits.check().err().unwrap_or(ExportError::Cancelled))
                    }
                    CopyError::Read(error) => Err(io("reading", error)),
                    CopyError::Write(error) => Err(ExportError::io("staging a resource", error)),
                };
            }
        };
        let name = Self::content_name(real, &copied.digest);
        if let (Some(assets), Some(part)) = (&self.assets, part) {
            if self.names.contains(&name) {
                std::fs::remove_file(&part)
                    .map_err(|error| ExportError::io("removing a duplicate resource", error))?;
            } else {
                std::fs::rename(&part, assets.join(&name))
                    .map_err(|error| ExportError::io("placing a resource", error))?;
            }
        }
        let url = self.record_name(name);
        self.placed.insert(real.to_path_buf(), url.clone());
        Ok(Some(url))
    }
}

/// What a portable preparation reads.
pub(crate) struct PortableInput<'a> {
    pub tree: &'a SyntaxTree,
    pub source: &'a Rope,
    pub format: ExportFormat,
    pub theme: ExportTheme,
    /// Relative targets start here.
    pub document_dir: &'a Path,
    /// Local targets must resolve inside this directory.
    pub resource_root: &'a Path,
    /// Written before `assets/` in every resource URL: `""` for a document at
    /// the top of the output, `"../"` one folder down, and so on.
    pub asset_prefix: &'a str,
    /// Files that are never copied into the output.
    pub deny: Option<crate::materialize::Deny>,
}

/// The AST of a portable export with its resources already in the stage.
pub(crate) struct PreparedPortable {
    pub document: PandocDocument,
    /// Stylesheet URLs relative to the output directory.
    pub stylesheets: Vec<PathBuf>,
    /// Still open so a caller can place files a link names.
    pub images: Materializer,
}

impl PreparedPortable {
    /// Local targets that could not be exported, as written.
    pub(crate) fn skipped(&self) -> &[String] {
        self.images.skipped()
    }

    /// Distinct files in `assets/`.
    pub(crate) fn assets(&self) -> usize {
        self.images.assets_written()
    }
}

/// Builds the AST and copies its resources into `stage/assets`.
pub(crate) fn prepare_portable(
    input: &PortableInput<'_>,
    budget: &Budget,
    stage: Option<&Path>,
) -> Result<PreparedPortable, ExportError> {
    budget.check()?;
    let (tree, source) = (input.tree, input.source);
    let format = input.format;
    if !supports_portable_directory(format) {
        return Err(ExportError::invalid_argument(
            "a portable directory is available for HTML, Markdown, LaTeX and Typst only",
        ));
    }
    let generated = if stage.is_some() {
        let dir = TempDir::new()
            .map_err(|error| ExportError::io("creating the diagram directory", error))?;
        std::fs::create_dir(dir.path().join(GENERATED_PREFIX.trim_end_matches('/')))
            .map_err(|error| ExportError::io("creating the diagram directory", error))?;
        Some(dir)
    } else {
        None
    };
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
    let store = PortableStore::new(stage, budget, input.asset_prefix);
    let generated_path = generated.as_ref().map(TempDir::path);
    let mut images = Materializer::portable(
        input.document_dir,
        input.resource_root,
        generated_path,
        store,
        html,
        budget.clone(),
    )?
    .deny(input.deny.clone());
    if let Some(path) = generated_path {
        render_mermaids(tree, source, path, mermaid, &input.theme.mermaid(), budget)?;
    } else {
        render_mermaid_assets(
            tree,
            source,
            mermaid,
            &input.theme.mermaid(),
            budget,
            |name, bytes| {
                let asset = (bytes.len() as u64 <= MediaKind::Image.max_copy_bytes())
                    .then(|| PortableStore::asset_name(&name, bytes));
                images.plan_generated(&name, asset);
                Ok(())
            },
        )?;
    }
    rewrite_images(document.as_value_mut(), &mut images)?;
    let mut stylesheets = Vec::new();
    if html && let Some(path) = generated_path {
        stylesheets.push(place_stylesheet(&mut images, path, input.theme)?);
    }
    Ok(PreparedPortable {
        document,
        stylesheets,
        images,
    })
}

/// Puts the theme stylesheet into `stage/assets` for a page that has no
/// resources of its own (a generated index or error page), under the same
/// content-hash name [`prepare_portable`] gives it.
pub(crate) fn place_theme(
    stage: &Path,
    budget: &Budget,
    theme: ExportTheme,
    asset_prefix: &str,
) -> Result<PathBuf, ExportError> {
    place_stylesheet_text(stage, budget, "pica-theme.css", theme.css(), asset_prefix)
}

/// Puts the stylesheet `css` into `stage/assets` under its content-hash name
/// and returns its URL as written in a page `asset_prefix` below the root.
pub(crate) fn place_stylesheet_text(
    stage: &Path,
    budget: &Budget,
    file_name: &str,
    css: &str,
    asset_prefix: &str,
) -> Result<PathBuf, ExportError> {
    let scratch = TempDir::new()
        .map_err(|error| ExportError::io("creating the stylesheet directory", error))?;
    let path = scratch.path().join(file_name);
    std::fs::write(&path, css).map_err(|error| ExportError::io("writing a stylesheet", error))?;
    PortableStore::new(Some(stage), budget, asset_prefix)
        .place(&path, None)?
        .map(PathBuf::from)
        .ok_or_else(|| ExportError::invalid_argument("a stylesheet is too large"))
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
        environment: &dyn ExportEnvironment,
        runtime: &ReadyRuntime,
        cancel: &CancelToken,
        budget: &Budget,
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
        let prepared = prepare_portable(
            &PortableInput {
                tree: &self.tree,
                source: &self.source,
                format: self.format,
                theme: self.theme,
                document_dir: &self.document_dir,
                resource_root: target.resource_root,
                asset_prefix: "",
                deny: None,
            },
            budget,
            Some(stage.path()),
        )?;
        let timeout = budget.remaining()?;
        progress(ExportStage::Converting);
        let document = stage.path().join(target.file_name);
        environment.run(
            runtime,
            &ExportRequest {
                document: &prepared.document,
                format: self.format,
                output: &document,
                standalone: self.standalone,
                resource_paths: &[stage.path().to_path_buf()],
                stylesheets: &prepared.stylesheets,
                embed_resources: false,
                staging_root: None,
                metadata: &[],
                timeout,
                cancel: Some(cancel),
            },
        )?;
        budget.check()?;
        let bytes = directory_size(stage.path())?;
        publish(stage.path(), &self.output)?;
        Ok(ExportReport {
            output: self.output.clone(),
            revision: self.revision,
            bytes,
            portable: true,
            assets: prepared.assets(),
            skipped: prepared.skipped().to_vec(),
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
pub(crate) fn is_export_staging(name: &str) -> bool {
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
pub(crate) fn publish(stage: &Path, output: &Path) -> Result<(), ExportError> {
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

pub(crate) fn directory_size(directory: &Path) -> Result<u64, ExportError> {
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
