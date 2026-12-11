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
use std::sync::{Arc, Mutex, PoisonError};

use pica_buffer::Rope;
use pica_markdown::SyntaxTree;
use pica_media::{CopyError, MediaKind, copy_hashed, mark_process_start, sweep_stale_staging};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

use crate::assets::ExportTheme;
use crate::ast::{
    AstOptions, GlossaryExportMode, ImagePolicy, MermaidPolicy, PandocDocument,
    to_pandoc_with_glossary,
};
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
    /// A lossless Markdown bundle with a user-chosen media subdirectory (e.g.
    /// `"images"`, `"assets"`, `"."`), optional kind separation (`images/`, `audio/`,
    /// `video/`), and optional CDN base URL rewriting.
    PortableMarkdownBundle {
        /// The exported Markdown file name inside `ExportJob::output`.
        file_name: String,
        /// Local resources must be inside this directory (workspace root).
        resource_root: PathBuf,
        /// Target relative subdirectory for exported media (`"assets"`, `"images"`, `"."`).
        assets_dir: String,
        /// Separate exported media into `images/`, `audio/`, and `video/` subfolders.
        split_by_kind: bool,
        /// Optional public CDN base URL for rewriting media links.
        media_base_url: Option<String>,
        /// Optional `.pica-assets/ledger.json` public URL profile name.
        public_url_profile: Option<String>,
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

#[derive(Clone)]
struct StagedAsset {
    name: String,
    bytes: u64,
}

/// Resources already hashed in this site's build. Only lookups within the
/// workspace are shared; generated files belong to their own page.
#[derive(Clone)]
pub(crate) struct SharedAssets {
    root: Arc<Path>,
    placed: Arc<Mutex<HashMap<PathBuf, StagedAsset>>>,
}

impl SharedAssets {
    pub(crate) fn new(root: &Path) -> Self {
        Self {
            root: Arc::from(root),
            placed: Arc::default(),
        }
    }

    fn get(&self, path: &Path) -> Option<StagedAsset> {
        self.placed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(path)
            .cloned()
    }

    fn insert(&self, path: &Path, asset: StagedAsset) {
        if path.starts_with(&*self.root) {
            self.placed
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(path.to_path_buf(), asset);
        }
    }
}

/// Copies resources into `<stage>/assets` under their content-hash names.
pub(crate) struct PortableStore {
    assets: Option<PathBuf>,
    /// Written before `assets/` in every URL: `../` for a page in a folder.
    prefix: String,
    budget: Budget,
    placed: HashMap<PathBuf, StagedAsset>,
    shared: Option<SharedAssets>,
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
            shared: None,
            names: HashSet::new(),
            parts: 0,
        }
    }

    fn with_shared(mut self, shared: Option<&SharedAssets>) -> Self {
        self.shared = shared.cloned();
        self
    }

    pub(crate) fn place_css(&mut self, filename: &str, css: &str) -> Result<PathBuf, ExportError> {
        self.budget.check()?;
        let name = Self::asset_name(filename, css.as_bytes());
        if let Some(assets) = &self.assets {
            let target = assets.join(&name);
            if !target.is_file() {
                std::fs::create_dir_all(assets)
                    .and_then(|()| std::fs::write(target, css))
                    .map_err(|error| ExportError::io("placing a stylesheet", error))?;
            }
        }
        Ok(PathBuf::from(self.record_name(name)))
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
        self.budget.check()?;
        let budget = kind.unwrap_or(MediaKind::Image).max_copy_bytes();
        let existing = self
            .placed
            .get(real)
            .cloned()
            .or_else(|| self.shared.as_ref()?.get(real));
        if let Some(asset) = existing {
            return Ok((asset.bytes <= budget).then(|| self.record_name(asset.name)));
        }
        let io =
            |context: &str, error| ExportError::io(format!("{context} {}", real.display()), error);
        let mut input = File::open(real).map_err(|error| io("opening", error))?;
        let length = input
            .metadata()
            .map_err(|error| io("inspecting", error))?
            .len();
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
            let target = assets.join(&name);
            if target.is_file() {
                std::fs::remove_file(&part)
                    .map_err(|error| ExportError::io("removing a duplicate resource", error))?;
            } else {
                std::fs::rename(&part, target)
                    .map_err(|error| ExportError::io("placing a resource", error))?;
            }
        }
        let url = self.record_name(name.clone());
        let asset = StagedAsset {
            name,
            bytes: length,
        };
        if let Some(shared) = &self.shared {
            shared.insert(real, asset.clone());
        }
        self.placed.insert(real.to_path_buf(), asset);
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
    pub shared_assets: Option<&'a SharedAssets>,
    /// Optional custom syntax rules to degrade before AST generation.
    pub custom_syntax: Option<&'a pica_markdown::CustomSyntaxRuleSet>,
    /// Optional workspace/global glossary entries merged with document definitions.
    pub workspace_glossary: &'a [pica_markdown::GlossaryEntry],
    /// How glossary references are rendered in the exported AST.
    pub glossary_mode: GlossaryExportMode,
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
    let degraded_storage = crate::assets::degrade_if_enabled(
        input.tree,
        input.source,
        input.custom_syntax,
        crate::assets::degrade_target_for_format(input.format),
    );
    let (tree, source) = match &degraded_storage {
        Some((rope, tree)) => (tree, rope),
        None => (input.tree, input.source),
    };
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
    let mut document = to_pandoc_with_glossary(
        tree,
        source,
        &AstOptions {
            mermaid,
            images: ImagePolicy::WorkspaceRelative,
            glossary_mode: input.glossary_mode,
            ..AstOptions::default()
        },
        input.workspace_glossary,
    );
    let store =
        PortableStore::new(stage, budget, input.asset_prefix).with_shared(input.shared_assets);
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
    if html && stage.is_some() {
        stylesheets.push(images.place_css(input.theme.css())?);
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
    PortableStore::new(Some(stage), budget, asset_prefix).place_css(file_name, css)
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
        let stage = create_staging_dir(&self.output, false)?;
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
                shared_assets: None,
                custom_syntax: Some(&self.custom_syntax),
                workspace_glossary: &[],
                glossary_mode: GlossaryExportMode::default(),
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

/// Creates a staging directory beside `output` after sweeping stale staging
/// directories left by crashed processes.
pub(crate) fn create_staging_dir(
    output: &Path,
    create_parent: bool,
) -> Result<TempDir, ExportError> {
    let parent = output
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if create_parent {
        std::fs::create_dir_all(parent)
            .map_err(|error| ExportError::io("creating output parent directory", error))?;
    }
    mark_process_start();
    sweep_stale_staging(parent, &is_export_staging);
    tempfile::Builder::new()
        .prefix(STAGING_PREFIX)
        .tempdir_in(parent)
        .map_err(|error| ExportError::io("creating the staging directory", error))
}

/// A staging directory this module creates next to an output: the prefix plus
/// the six random characters `tempfile` appends.
pub(crate) fn is_export_staging(name: &str) -> bool {
    name.strip_prefix(STAGING_PREFIX).is_some_and(|rest| {
        rest.len() == 6 && rest.bytes().all(|byte| byte.is_ascii_alphanumeric())
    })
}

/// A plain, single-component file name.
pub(crate) fn validate_file_name(name: &str) -> Result<(), ExportError> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn site_pages_share_one_staged_asset_with_page_relative_links() {
        let workspace = tempfile::tempdir().expect("workspace");
        let output = tempfile::tempdir().expect("stage");
        let attachment = workspace.path().join("attachment.pdf");
        std::fs::write(&attachment, b"the staged attachment").expect("attachment");
        let shared = SharedAssets::new(workspace.path());
        let cancel = CancelToken::new();
        let budget = Budget::starting_now(std::time::Duration::from_secs(30), &cancel);

        let stage = Some(output.path());
        let mut first = PortableStore::new(stage, &budget, "").with_shared(Some(&shared));
        let link = first
            .place(&attachment, None)
            .expect("place")
            .expect("link");
        // This store has already resolved the same workspace path. A second
        // reader would fail, while the build can safely use its staged copy.
        std::fs::remove_file(&attachment).expect("remove source");
        let mut nested = PortableStore::new(stage, &budget, "../").with_shared(Some(&shared));
        assert_eq!(
            nested.place(&attachment, None).expect("reuse"),
            Some(format!("../{link}"))
        );
        assert_eq!(nested.written(), 1);
        assert_eq!(
            std::fs::read(output.path().join(&link)).expect("staged file"),
            b"the staged attachment"
        );
    }
}
