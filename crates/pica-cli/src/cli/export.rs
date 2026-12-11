//! Single-document export and static site export/publish CLI grammar.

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

/// Arguments of `pica export`.
#[derive(Debug, Args)]
pub struct ExportArgs {
    /// The Markdown file to export.
    #[arg(value_name = "INPUT")]
    pub input: PathBuf,
    /// The output format.
    #[arg(long, value_enum, value_name = "FORMAT")]
    pub to: TargetFormat,
    /// The file to write (required for every format but `json`, which
    /// defaults to stdout).
    #[arg(short, long, value_name = "OUTPUT")]
    pub output: Option<PathBuf>,
    /// Kill the converters after this many seconds.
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
    /// Keep `http` and `https` images in the `--to json` AST (off by default).
    /// Converted formats never fetch remote images, and only images below the
    /// input file's directory are embedded.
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
    /// Separate exported media into `images/`, `audio/`, and `video/` subfolders under `--assets-dir`.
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
    /// Workspace root directory sandboxing local media reads during `--portable` export
    /// (defaults to the input document's parent directory).
    #[arg(long, value_name = "DIR")]
    pub workspace: Option<PathBuf>,
    /// How glossary terms (`[[term:...]]`, `*[Term]:`, and vault entries) are exported.
    #[arg(long, value_enum, value_name = "MODE")]
    pub glossary_mode: Option<GlossaryModeArg>,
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
