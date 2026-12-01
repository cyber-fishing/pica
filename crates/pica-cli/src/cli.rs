//! The command-line grammar.

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};

/// Pica: a Markdown notes workbench on the command line.
#[derive(Debug, Parser)]
#[command(name = "pica", version, about, propagate_version = true)]
pub struct Cli {
    /// What to do.
    #[command(subcommand)]
    pub command: Command,
}

/// The subcommands.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Serve a workspace to an AI agent over MCP on stdin/stdout.
    Mcp(McpArgs),
    /// Report Markdown diagnostics (exit code 1 when any is an error).
    Check(CheckArgs),
    /// Format Markdown with the same CST rules as the desktop editor.
    Format(FormatArgs),
    /// Export a Markdown file through the Pandoc JSON AST, using the Pandoc and
    /// Typst installed with Pica (no other copy is ever used).
    Export(ExportArgs),
    /// Export a workspace as a static website, using the Pandoc installed with
    /// Pica (see `--help` for the output folder rules).
    ExportSite(ExportSiteArgs),
    /// Build the site and publish it to a Git branch (GitHub Pages or any
    /// remote) after showing what will change and asking for confirmation.
    PublishSite(PublishSiteArgs),
    /// Search every Markdown file of a workspace (exit code 3 when incomplete).
    #[command(after_help = SEARCH_EXIT_CODES)]
    Search(SearchArgs),
}

/// Exit codes of `pica search`, shown by `pica search --help`.
///
/// Exit code 3 is new: a search that hit `--limit` or skipped unreadable files
/// used to exit 0 and now exits 3 after printing everything it found.
const SEARCH_EXIT_CODES: &str = "\
Exit codes:
  0  complete: every file was searched and no hit was cut off
  3  incomplete: hits were truncated at --limit, or some files were skipped
     (the hits found and the skipped paths are still printed)
  other nonzero  the search itself failed (bad pattern, unreadable workspace)

Migration: scripts that treated exit 0 as \"the search ran\" must now accept 3
as \"ran, but the result is partial\", or raise --limit until the exit code is 0.
Control characters in a hit's text are printed as escape sequences.";

/// How agent writes take effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum ModeArg {
    /// Refuse every write.
    ReadOnly,
    /// Hold writes as proposals for a human to review.
    ReviewRequired,
    /// Apply and save writes immediately.
    AutoApply,
}

/// How findings and results are printed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub enum OutputFormat {
    /// One finding per line.
    #[default]
    Text,
    /// One JSON document.
    Json,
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

/// Arguments of `pica mcp`.
#[derive(Debug, Args)]
pub struct McpArgs {
    /// The workspace directory to serve or attach to (default: current directory).
    #[arg(long, value_name = "DIR", default_value = ".")]
    pub workspace: PathBuf,
    /// Force an independent disk-backed Headless server, even when a desktop runs.
    #[arg(long, conflicts_with = "live")]
    pub headless: bool,
    /// Require Live-Attached mode; connection failure is an error, never a fallback.
    #[arg(long)]
    pub live: bool,
    /// The write policy for Headless edits; a Live desktop remains authoritative.
    #[arg(long, value_enum, default_value = "read-only")]
    pub mode: ModeArg,
}

/// Arguments of `pica check`.
#[derive(Debug, Args)]
pub struct CheckArgs {
    /// The workspace directory (default: the current directory).
    #[arg(long, value_name = "DIR", default_value = ".")]
    pub workspace: PathBuf,
    /// Output format. JSON `range` values are UTF-8 byte offsets; `line` and
    /// `column` are 1-based, the column counting Unicode scalar values.
    #[arg(long, value_enum, default_value_t)]
    pub format: OutputFormat,
    /// Files to check, workspace-relative or absolute inside it
    /// (default: every Markdown file of the workspace).
    #[arg(value_name = "PATH")]
    pub paths: Vec<PathBuf>,
}

/// Arguments of `pica format`.
#[derive(Debug, Args)]
pub struct FormatArgs {
    /// Workspace root, also used to resolve relative file paths.
    #[arg(long, value_name = "DIR", default_value = ".")]
    pub workspace: PathBuf,
    /// Print paths that would change and exit with code 1 if any need formatting.
    #[arg(long, conflicts_with = "write")]
    pub check: bool,
    /// Save changed files in place. Each write is atomic.
    #[arg(long)]
    pub write: bool,
    /// Markdown paths inside the workspace. Without --check or --write,
    /// provide one path to print its formatted bytes to stdout.
    #[arg(value_name = "PATH", required = true)]
    pub paths: Vec<PathBuf>,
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
    /// List the files that would be written and stop.
    #[arg(long)]
    pub dry_run: bool,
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
    /// Where the private publish clones live (default: Pica's data folder).
    #[arg(long, value_name = "DIR")]
    pub cache_dir: Option<PathBuf>,
}

/// Arguments of `pica search`.
#[derive(Debug, Args)]
pub struct SearchArgs {
    /// The text or regular expression to find.
    #[arg(value_name = "PATTERN", allow_hyphen_values = true)]
    pub pattern: String,
    /// The workspace directory (default: the current directory).
    #[arg(long, value_name = "DIR", default_value = ".")]
    pub workspace: PathBuf,
    /// Treat the pattern as a regular expression.
    #[arg(long)]
    pub regex: bool,
    /// Match letter case exactly.
    #[arg(long)]
    pub case_sensitive: bool,
    /// Match whole words only.
    #[arg(long)]
    pub whole_word: bool,
    /// The most hits to return.
    #[arg(long, value_name = "N", default_value_t = 200, value_parser = positive)]
    pub limit: usize,
    /// Output format. JSON `range` values are UTF-8 byte offsets and `line`
    /// is 1-based.
    #[arg(long, value_enum, default_value_t)]
    pub format: OutputFormat,
}

/// Parses a whole number of at least 1.
fn positive(raw: &str) -> Result<usize, String> {
    match raw.parse::<usize>() {
        Ok(0) => Err("must be at least 1".to_owned()),
        Ok(value) => Ok(value),
        Err(error) => Err(error.to_string()),
    }
}
