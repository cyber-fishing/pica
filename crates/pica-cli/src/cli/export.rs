//! Single-document export, batch export, and static site export/publish CLI grammar.

use std::path::PathBuf;

use clap::{Args, ValueEnum};

/// Shared `--dry-run` and `--json` flags for site commands.
#[derive(Clone, Copy, Debug, Args)]
pub struct DryRunJsonArgs {
    /// Preview the planned output or changes without mutating the target.
    #[arg(long)]
    pub dry_run: bool,
    /// Emit machine-readable JSON output.
    #[arg(long)]
    pub json: bool,
}

/// The output formats `export` can produce.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum TargetFormat {
    /// The Pandoc JSON AST itself; needs no export runtime.
    Json,
    /// HTML 5.
    Html,
    /// Word (`.docx`).
    Docx,
    /// EPUB.
    Epub,
    /// OpenDocument text.
    Odt,
    /// Rich text format.
    Rtf,
    /// LaTeX source.
    Latex,
    /// Typst source.
    Typst,
    /// PowerPoint (`.pptx`).
    Pptx,
    /// PDF (Pandoc writes Typst, the bundled Typst compiles it).
    Pdf,
    /// Plain text.
    Plain,
    /// Pandoc Markdown.
    Markdown,
}

/// Arguments of `pica export` (supports both single-document and batch export).
#[derive(Debug, Args)]
pub struct ExportArgs {
    /// One or more Markdown files or directories to export (omit when using `--all`).
    #[arg(value_name = "INPUT")]
    pub inputs: Vec<PathBuf>,
    /// Export every listed Markdown note in `--workspace` (respecting `.gitignore`,
    /// `.picaignore`, hidden files, and `.pica-*`).
    #[arg(long)]
    pub all: bool,
    /// The output format.
    #[arg(long, value_enum, value_name = "FORMAT")]
    pub to: TargetFormat,
    /// The file (or portable directory) to write in single-file mode (required for
    /// every format except `json`, which defaults to stdout).
    #[arg(short, long, value_name = "OUTPUT", conflicts_with = "output_dir")]
    pub output: Option<PathBuf>,
    /// Destination directory for batch export (must lie outside the workspace).
    #[arg(long, value_name = "DIR", conflicts_with = "output")]
    pub output_dir: Option<PathBuf>,
    /// Kill the converters after this many seconds (per note in batch mode).
    #[arg(
        long,
        value_name = "SECONDS",
        default_value_t = 120,
        value_parser = clap::value_parser!(u64).range(1..)
    )]
    pub timeout: u64,
    /// Produce a complete document (`pandoc --standalone`).
    #[arg(long)]
    pub standalone: bool,
    /// Theme palette for generated HTML and Mermaid diagrams.
    #[arg(long, value_enum, default_value_t)]
    pub theme: SiteTheme,
    /// Keep `http` and `https` images in the `--to json` AST (off by default).
    /// Converted formats never fetch remote images, and only images below the
    /// workspace/document directory are embedded.
    #[arg(long)]
    pub allow_remote_images: bool,
    /// Export into a portable self-contained directory alongside referenced media.
    /// For `--to markdown`, runs pure-Rust lossless CST rewriting with zero Pandoc dependency.
    #[arg(long)]
    pub portable: bool,
    /// Relative media subfolder inside a `--portable` Markdown export directory
    /// (e.g. `images`, `assets`, `img/2026`, or `.` to place media directly beside the `.md` file).
    #[arg(long, value_name = "DIR", default_value = "assets")]
    pub assets_dir: String,
    /// Shared deduplicated media folder inside `--output-dir` for portable batch export
    /// (default: `assets`).
    #[arg(long, value_name = "DIR", conflicts_with = "per_note_assets")]
    pub shared_assets_dir: Option<String>,
    /// Place exported media beside each note instead of sharing one deduplicated folder.
    #[arg(long, conflicts_with = "shared_assets_dir")]
    pub per_note_assets: bool,
    /// Separate exported media into `images/`, `audio/`, and `video/` subfolders under assets dir.
    #[arg(long)]
    pub split_media_by_kind: bool,
    /// Optional public CDN base URL (e.g. `https://cdn.example.com/blog`) for rewriting
    /// media links during `--portable` Markdown export.
    #[arg(long, value_name = "URL")]
    pub media_base_url: Option<String>,
    /// Optional `.pica-assets/ledger.json` public URL profile (e.g. `default`) used to rewrite
    /// media links to assigned per-asset URLs during `--portable` Markdown export.
    #[arg(long, value_name = "PROFILE")]
    pub public_url_profile: Option<String>,
    /// Workspace root directory sandboxing note and local media reads.
    #[arg(long, value_name = "DIR")]
    pub workspace: Option<PathBuf>,
    /// How glossary terms (`[[term:...]]`, `*[Term]:`, and vault entries) are exported.
    #[arg(long, value_enum, value_name = "MODE")]
    pub glossary_mode: Option<GlossaryModeArg>,
    /// Flatten batch outputs into the root of `--output-dir` instead of mirroring folders.
    #[arg(long)]
    pub flat: bool,
    /// How filename collisions are handled under `--flat` (`error` or `suffix`).
    #[arg(long, value_enum, value_name = "POLICY")]
    pub collision: Option<BatchCollisionArg>,
    /// How local cross-note links are processed in batch export (`rewrite`, `plain`, or `strict`).
    #[arg(long, value_enum, value_name = "POLICY")]
    pub link_policy: Option<LinkPolicyArg>,
    /// Fail preflight without writing when any broken link, out-of-batch link, or missing/escaping media is found.
    #[arg(long)]
    pub strict: bool,
    /// Exclude notes hidden by frontmatter (`draft: true` / `publish: false`) or `.pica-site.toml`.
    #[arg(long, conflicts_with = "only_published")]
    pub exclude_drafts: bool,
    /// Export only published notes (same visibility rules as `export-site`).
    #[arg(long, conflicts_with = "exclude_drafts")]
    pub only_published: bool,
    /// Include only notes matching at least one frontmatter or inline `#tag` (repeatable).
    #[arg(long = "tag", value_name = "TAG")]
    pub tags: Vec<String>,
    /// Include only notes whose workspace-relative path matches at least one glob (repeatable).
    #[arg(long = "include", value_name = "GLOB")]
    pub include: Vec<String>,
    /// Exclude notes whose workspace-relative path matches any glob (repeatable).
    #[arg(long = "exclude", value_name = "GLOB")]
    pub exclude: Vec<String>,
    /// Maximum concurrent note exports in batch mode (default: min(CPU, 4)).
    #[arg(long, value_name = "N", value_parser = super::positive)]
    pub jobs: Option<usize>,
    /// Skip unchanged notes whose outputs match `.pica-export-manifest.json`.
    #[arg(long)]
    pub incremental: bool,
    /// Allow writing batch output into an existing non-empty unfamiliar directory.
    #[arg(long)]
    pub overwrite: bool,
    /// Continue exporting remaining notes when one fails (default in batch mode).
    #[arg(long, conflicts_with = "fail_fast")]
    pub continue_on_error: bool,
    /// Abort batch export on the first note failure and discard staged output.
    #[arg(long, conflicts_with = "continue_on_error")]
    pub fail_fast: bool,
    /// Shared `--dry-run` and `--json` flags.
    #[command(flatten)]
    pub out: DryRunJsonArgs,
}

/// CLI selector for [`pica_export::FlatCollisionPolicy`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum BatchCollisionArg {
    /// Fail during planning when two notes map to the same filename.
    Error,
    /// Deterministically disambiguate colliding filenames with `-2`, `-3`, ...
    Suffix,
}

impl From<BatchCollisionArg> for pica_export::FlatCollisionPolicy {
    fn from(value: BatchCollisionArg) -> Self {
        match value {
            BatchCollisionArg::Error => Self::Error,
            BatchCollisionArg::Suffix => Self::Suffix,
        }
    }
}

/// CLI selector for [`pica_export::LinkPolicy`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum LinkPolicyArg {
    /// Rewrite cross-note links within the batch to target relative paths/extensions.
    Rewrite,
    /// Downgrade local cross-note links to plain text.
    Plain,
    /// Rewrite in-batch links and fail preflight on any broken link or missing media.
    Strict,
}

impl From<LinkPolicyArg> for pica_export::LinkPolicy {
    fn from(value: LinkPolicyArg) -> Self {
        match value {
            LinkPolicyArg::Rewrite => Self::Rewrite,
            LinkPolicyArg::Plain => Self::Plain,
            LinkPolicyArg::Strict => Self::Strict,
        }
    }
}

/// CLI selector for [`pica_export::GlossaryExportMode`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum GlossaryModeArg {
    /// Strip glossary syntax cleanly, leaving natural prose.
    Plain,
    /// Convert referenced terms into standard end-of-document footnotes.
    Footnotes,
    /// Keep clean prose and append a Glossary / 本篇名词解释 section.
    Appendix,
}

impl From<GlossaryModeArg> for pica_export::GlossaryExportMode {
    fn from(value: GlossaryModeArg) -> Self {
        match value {
            GlossaryModeArg::Plain => Self::Plain,
            GlossaryModeArg::Footnotes => Self::Footnotes,
            GlossaryModeArg::Appendix => Self::Appendix,
        }
    }
}

/// The colours of an exported site.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub enum SiteTheme {
    /// Light paper and dark ink.
    #[default]
    Light,
    /// Dark paper and light ink.
    Dark,
}

/// What both site commands build the site from.
#[derive(Clone, Debug, Args)]
pub struct SiteBuildArgs {
    /// The workspace directory (default: the current directory). Every
    /// Markdown file its tree lists becomes a page; `.gitignore`, hidden
    /// files and `.pica-*` are skipped.
    #[arg(long, value_name = "DIR", default_value = ".")]
    pub workspace: PathBuf,
    /// The public address, such as `https://user.github.io/repository/`. Adds
    /// a sitemap; links stay relative and work under any sub-path.
    #[arg(long, value_name = "URL")]
    pub base_url: Option<String>,
    /// The site name (default: the workspace folder's name).
    #[arg(long, value_name = "TITLE")]
    pub title: Option<String>,
    /// The colours of the pages.
    #[arg(long, value_enum, default_value_t)]
    pub theme: SiteTheme,
    /// Do not write the `.nojekyll` file GitHub Pages needs.
    #[arg(long)]
    pub no_nojekyll: bool,
    /// Fail, writing nothing, when a link or resource would be broken.
    #[arg(long)]
    pub strict: bool,
    /// Kill the converters after this many seconds.
    #[arg(
        long,
        value_name = "SECONDS",
        default_value_t = 600,
        value_parser = clap::value_parser!(u64).range(1..)
    )]
    pub timeout: u64,
}

/// Arguments of `pica export-site`.
#[derive(Debug, Args)]
pub struct ExportSiteArgs {
    /// How the site is built.
    #[command(flatten)]
    pub build: SiteBuildArgs,
    /// The folder to write the site to. It must be new, empty, or the output of
    /// an earlier site export (marked by a `.pica-site` file listing what Pica
    /// wrote, replaced as a whole unless something else was added to it); any
    /// other folder, and the workspace or anything inside it, is refused.
    #[arg(short, long, value_name = "DIR")]
    pub output: PathBuf,
    /// Shared `--dry-run` and `--json` flags.
    #[command(flatten)]
    pub out: DryRunJsonArgs,
}

/// Arguments of `pica publish-site`.
#[derive(Debug, Args)]
pub struct PublishSiteArgs {
    /// How the site is built.
    #[command(flatten)]
    pub build: SiteBuildArgs,
    /// The Git remote to publish to: a URL or a local path, without
    /// credentials (default: the workspace repository's `origin`). Sign in
    /// with git itself (SSH agent or credential helper); nothing is stored.
    #[arg(long, value_name = "URL")]
    pub remote: Option<String>,
    /// The branch to update.
    #[arg(long, value_name = "BRANCH", default_value = "gh-pages")]
    pub branch: String,
    /// Publish into this folder of the branch, such as `docs`, instead of its top.
    #[arg(long, value_name = "FOLDER")]
    pub subdir: Option<String>,
    /// Replace the remote branch's history with one new commit (a leased
    /// force push). Off by default: the push is fast-forward only.
    #[arg(long)]
    pub replace_history: bool,
    /// List Pica-published sites currently on the remote `--branch` without
    /// building or modifying anything.
    #[arg(long, conflicts_with_all = ["unpublish", "unpublish_paths", "replace_history"])]
    pub list_sites: bool,
    /// Remove Pica-published files on the remote `--branch` (scoped to
    /// `--subdir` if given, or the root site otherwise) while preserving
    /// non-Pica files such as `CNAME`.
    #[arg(long, conflicts_with_all = ["list_sites", "replace_history"])]
    pub unpublish: bool,
    /// Restrict `--unpublish` to specific relative Pica-published file path(s)
    /// (repeatable; requires `--unpublish`).
    #[arg(
        long = "unpublish-path",
        value_name = "PATH",
        requires = "unpublish",
        conflicts_with = "list_sites"
    )]
    pub unpublish_paths: Vec<String>,
    /// Push without asking after showing the remote, branch and file counts.
    #[arg(short, long)]
    pub yes: bool,
    /// Shared `--dry-run` and `--json` flags.
    #[command(flatten)]
    pub out: DryRunJsonArgs,
    /// Where the private publish clones live (default: Pica's data folder).
    #[arg(long, value_name = "DIR")]
    pub cache_dir: Option<PathBuf>,
}
