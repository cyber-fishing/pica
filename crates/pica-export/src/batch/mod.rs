//! Headless batch note export engine (`pica-export::batch`).
//!
//! Provides zero-UI-dependency multi-note planning and execution across all 12
//! Pica export formats (Pandoc JSON AST + 11 [`ExportFormat`] targets), pure-Rust
//! lossless CST portable Markdown bundling with content-hash shared media
//! deduplication, cross-note link rewriting, custom syntax degradation, glossary
//! export composition, bounded concurrency, `--incremental` manifest skipping,
//! output directory safety guards, and atomic staging publish.

mod convert;
mod discover;
mod glob;
mod links;
mod media_store;
mod plan;
mod report;
mod run;
mod safety;
mod single;
mod tags;

use std::path::PathBuf;
use std::time::Duration;

use pica_markdown::{CustomSyntaxRuleSet, GlossaryEntry};
use serde::{Deserialize, Serialize};

use crate::assets::ExportTheme;
use crate::ast::GlossaryExportMode;
use crate::pandoc::ExportFormat;

pub use plan::{load_workspace_custom_syntax, plan_batch_export};
pub use report::{
    BATCH_MANIFEST_FILE, BATCH_MANIFEST_VERSION, BatchExportItem, BatchExportPlan,
    BatchExportProgress, BatchExportReport, BatchExportSummary, BatchItemStatus, BatchManifest,
    BatchRuntimeCheck, BatchStage, BatchWarning, BatchWarningKind, ManifestEntry,
};
pub use run::run_batch_export;
pub use single::{SinglePlanRequest, plan_single_export};

/// All 12 target formats supported by single and batch export (Pandoc JSON AST
/// plus all 11 [`ExportFormat`] targets).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BatchTargetFormat {
    /// Pandoc JSON AST (`.json`, pure Rust, zero external runtime).
    Json,
    /// HTML 5 (`.html`).
    Html,
    /// PDF via bundled Pandoc + Typst (`.pdf`).
    Pdf,
    /// Microsoft Word (`.docx`).
    Docx,
    /// EPUB e-book (`.epub`).
    Epub,
    /// OpenDocument Text (`.odt`).
    Odt,
    /// Rich Text Format (`.rtf`).
    Rtf,
    /// LaTeX source (`.tex`).
    Latex,
    /// Typst source (`.typ`).
    Typst,
    /// PowerPoint (`.pptx`).
    Pptx,
    /// Plain text (`.txt`).
    Plain,
    /// Markdown (`.md`, pure-Rust lossless CST pipeline).
    Markdown,
}

impl BatchTargetFormat {
    /// Canonical lowercase format name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Html => ExportFormat::Html.name(),
            Self::Pdf => ExportFormat::Pdf.name(),
            Self::Docx => ExportFormat::Docx.name(),
            Self::Epub => ExportFormat::Epub.name(),
            Self::Odt => ExportFormat::Odt.name(),
            Self::Rtf => ExportFormat::Rtf.name(),
            Self::Latex => ExportFormat::Latex.name(),
            Self::Typst => ExportFormat::Typst.name(),
            Self::Pptx => ExportFormat::Pptx.name(),
            Self::Plain => ExportFormat::Plain.name(),
            Self::Markdown => ExportFormat::Markdown.name(),
        }
    }

    /// Conventional output file extension without leading dot.
    #[must_use]
    pub const fn default_extension(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Html => ExportFormat::Html.default_extension(),
            Self::Pdf => ExportFormat::Pdf.default_extension(),
            Self::Docx => ExportFormat::Docx.default_extension(),
            Self::Epub => ExportFormat::Epub.default_extension(),
            Self::Odt => ExportFormat::Odt.default_extension(),
            Self::Rtf => ExportFormat::Rtf.default_extension(),
            Self::Latex => ExportFormat::Latex.default_extension(),
            Self::Typst => ExportFormat::Typst.default_extension(),
            Self::Pptx => ExportFormat::Pptx.default_extension(),
            Self::Plain => ExportFormat::Plain.default_extension(),
            Self::Markdown => ExportFormat::Markdown.default_extension(),
        }
    }

    /// Corresponding [`ExportFormat`], or `None` for [`Self::Json`].
    #[must_use]
    pub const fn as_export_format(self) -> Option<ExportFormat> {
        Some(match self {
            Self::Json => return None,
            Self::Html => ExportFormat::Html,
            Self::Pdf => ExportFormat::Pdf,
            Self::Docx => ExportFormat::Docx,
            Self::Epub => ExportFormat::Epub,
            Self::Odt => ExportFormat::Odt,
            Self::Rtf => ExportFormat::Rtf,
            Self::Latex => ExportFormat::Latex,
            Self::Typst => ExportFormat::Typst,
            Self::Pptx => ExportFormat::Pptx,
            Self::Plain => ExportFormat::Plain,
            Self::Markdown => ExportFormat::Markdown,
        })
    }

    /// Converts from [`ExportFormat`].
    #[must_use]
    pub const fn from_export_format(format: ExportFormat) -> Self {
        match format {
            ExportFormat::Html => Self::Html,
            ExportFormat::Pdf => Self::Pdf,
            ExportFormat::Docx => Self::Docx,
            ExportFormat::Epub => Self::Epub,
            ExportFormat::Odt => Self::Odt,
            ExportFormat::Rtf => Self::Rtf,
            ExportFormat::Latex => Self::Latex,
            ExportFormat::Typst => Self::Typst,
            ExportFormat::Pptx => Self::Pptx,
            ExportFormat::Plain => Self::Plain,
            ExportFormat::Markdown => Self::Markdown,
        }
    }

    /// Whether this target requires the bundled Pandoc/Typst runtime.
    ///
    /// Both `Json` (Pandoc JSON AST) and `Markdown` (lossless CST pipeline)
    /// execute purely in Rust without external binaries.
    #[must_use]
    pub const fn needs_runtime(self) -> bool {
        !matches!(self, Self::Json | Self::Markdown)
    }
}

/// Phase-1 per-note export vs reserved phase-2 merged anthology mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BatchOutputMode {
    /// Export each matched note to its own output file.
    #[default]
    PerNote,
    /// Reserved extension slot for merged multi-note PDF / DOCX / EPUB output.
    Merge,
}

/// How filename collisions are handled under [`BatchOutputLayout::Flat`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FlatCollisionPolicy {
    /// Fail explicitly during `plan()` (never silently overwrite).
    #[default]
    Error,
    /// Deterministically disambiguate with `-2`, `-3`, ... suffixes.
    Suffix,
}

/// Directory layout of exported files inside `output_dir`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum BatchOutputLayout {
    /// Preserve relative directory structure (`docs/a/b.md` -> `<out>/docs/a/b.ext`).
    #[default]
    Mirror,
    /// Flatten all outputs into the root of `output_dir`.
    Flat {
        /// How colliding filenames are handled.
        collision: FlatCollisionPolicy,
    },
}

/// Media placement strategy for portable batch exports.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum BatchMediaLayout {
    /// Single shared, content-hash deduplicated media folder under `<output_dir>/<dir>`.
    SharedAssetsDir {
        /// Relative folder name inside `output_dir` (default `"assets"`).
        dir: String,
    },
    /// Per-note media folder placed beside each exported note (`<note_dir>/<dir>`).
    PerNoteAssets {
        /// Relative folder name beside each note (default `"assets"`).
        dir: String,
    },
}

impl Default for BatchMediaLayout {
    fn default() -> Self {
        Self::SharedAssetsDir {
            dir: "assets".to_owned(),
        }
    }
}

/// How cross-note Markdown links are processed during batch export.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LinkPolicy {
    /// Rewrite links targeting notes in this batch to their relative output path
    /// and target extension; emit warnings for out-of-batch or broken links.
    #[default]
    Rewrite,
    /// Downgrade local cross-note links to plain text; emit warnings for
    /// out-of-batch or broken links.
    Plain,
    /// Rewrite in-batch links like [`Self::Rewrite`], and fail preflight if any
    /// broken link, out-of-batch link, or missing/escaping media exists.
    Strict,
}

/// Draft / publish visibility filter for batch target discovery.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BatchVisibilityFilter {
    /// Export every matched note regardless of draft/publish flags.
    #[default]
    All,
    /// Exclude notes hidden by frontmatter (`draft: true`, `publish: false`, or
    /// unclear frontmatter) or `.pica-site.toml`.
    ExcludeDrafts,
    /// Export only published notes (same visibility rules as site publishing).
    OnlyPublished,
}

/// Per-note failure handling policy during batch execution.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FailurePolicy {
    /// Continue exporting remaining notes when one fails and summarize all errors.
    #[default]
    ContinueOnError,
    /// Abort remaining notes on the first failure and discard staged output.
    FailFast,
}

/// Returns the default bounded worker concurrency (`min(available_cpus, 4)`).
#[must_use]
pub fn default_batch_jobs() -> usize {
    std::thread::available_parallelism()
        .map(usize::from)
        .unwrap_or(1)
        .clamp(1, 4)
}

/// Full configuration for one batch export planning or execution call.
#[derive(Clone, Debug)]
pub struct BatchExportRequest {
    /// Workspace root sandboxing all input and local media reads.
    pub workspace_root: PathBuf,
    /// Explicit input file or directory paths (relative to `workspace_root` or
    /// absolute inside it).
    pub inputs: Vec<PathBuf>,
    /// Export every listed Markdown note in the workspace (respects `.gitignore`,
    /// `.picaignore`, hidden files, and `.pica-*`).
    pub all: bool,
    /// Destination directory (must be outside `workspace_root` and not contain it).
    pub output_dir: PathBuf,
    /// Target export format (all 12 formats).
    pub format: BatchTargetFormat,
    /// Per-note or reserved merge output mode.
    pub output_mode: BatchOutputMode,
    /// Mirror or flat directory layout.
    pub layout: BatchOutputLayout,
    /// Portable output mode (pure-Rust CST media bundling for Markdown; portable
    /// directory with assets for HTML/LaTeX/Typst).
    pub portable: bool,
    /// Shared vs per-note media layout when `portable` is enabled.
    pub media_layout: BatchMediaLayout,
    /// Separate exported media into `images/`, `audio/`, and `video/` subfolders.
    pub split_media_by_kind: bool,
    /// Optional CDN base URL for rewriting media links in portable Markdown.
    pub media_base_url: Option<String>,
    /// Optional `.pica-assets/ledger.json` public URL profile for portable Markdown.
    pub public_url_profile: Option<String>,
    /// Produce complete documents (`pandoc --standalone`).
    pub standalone: bool,
    /// Theme palette for generated HTML/Mermaid assets.
    pub theme: ExportTheme,
    /// Keep `http`/`https` images in `--to json` AST output only.
    pub allow_remote_images: bool,
    /// Optional glossary export mode (`plain` | `footnotes` | `appendix`).
    pub glossary_mode: Option<GlossaryExportMode>,
    /// Pre-loaded workspace + global glossary vault entries (loaded once).
    pub workspace_glossary: Vec<GlossaryEntry>,
    /// Pre-loaded merged global + workspace custom syntax rules (loaded once).
    pub custom_syntax: CustomSyntaxRuleSet,
    /// Cross-note link policy (`rewrite` | `plain` | `strict`).
    pub link_policy: LinkPolicy,
    /// Fail preflight on any broken link, out-of-batch note link, or missing/escaping media.
    pub strict: bool,
    /// Draft / publish visibility filter.
    pub visibility: BatchVisibilityFilter,
    /// Include only notes with at least one matching frontmatter or inline `#tag`.
    pub tags: Vec<String>,
    /// Include glob filters (empty includes all).
    pub include_globs: Vec<String>,
    /// Exclude glob filters.
    pub exclude_globs: Vec<String>,
    /// Bounded worker concurrency (default [`default_batch_jobs`]).
    pub jobs: usize,
    /// Per-note conversion timeout.
    pub timeout: Duration,
    /// Skip unchanged notes whose outputs and assets match `.pica-export-manifest.json`.
    pub incremental: bool,
    /// Allow overwriting an existing non-empty unfamiliar output directory.
    pub overwrite: bool,
    /// Continue-on-error (default) vs fail-fast.
    pub failure_policy: FailurePolicy,
}

impl BatchExportRequest {
    /// Creates a request with safe defaults targeting `output_dir` in `format`.
    #[must_use]
    pub fn new(workspace_root: PathBuf, output_dir: PathBuf, format: BatchTargetFormat) -> Self {
        Self {
            workspace_root,
            inputs: Vec::new(),
            all: false,
            output_dir,
            format,
            output_mode: BatchOutputMode::PerNote,
            layout: BatchOutputLayout::Mirror,
            portable: false,
            media_layout: BatchMediaLayout::default(),
            split_media_by_kind: false,
            media_base_url: None,
            public_url_profile: None,
            standalone: false,
            theme: ExportTheme::Light,
            allow_remote_images: false,
            glossary_mode: None,
            workspace_glossary: Vec::new(),
            custom_syntax: CustomSyntaxRuleSet::default(),
            link_policy: LinkPolicy::Rewrite,
            strict: false,
            visibility: BatchVisibilityFilter::All,
            tags: Vec::new(),
            include_globs: Vec::new(),
            exclude_globs: Vec::new(),
            jobs: default_batch_jobs(),
            timeout: Duration::from_secs(120),
            incremental: false,
            overwrite: false,
            failure_policy: FailurePolicy::ContinueOnError,
        }
    }
}
