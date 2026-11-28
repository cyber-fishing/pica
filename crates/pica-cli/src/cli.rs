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
    /// Export a Markdown file through the Pandoc JSON AST.
    Export(ExportArgs),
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
    /// The Pandoc JSON AST itself; needs no pandoc.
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
    /// PDF (needs a PDF engine).
    Pdf,
    /// Plain text.
    Plain,
    /// Pandoc Markdown.
    Markdown,
}

/// The PDF engines pandoc can drive.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum EngineArg {
    /// `typst`.
    Typst,
    /// `xelatex`.
    Xelatex,
    /// `lualatex`.
    Lualatex,
    /// `weasyprint`.
    Weasyprint,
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
    /// The pandoc executable (default: `$PANDOC`, then `PATH`).
    #[arg(long, value_name = "PATH")]
    pub pandoc: Option<PathBuf>,
    /// The PDF engine for `--to pdf` (default: the first one found).
    #[arg(long, value_enum, value_name = "ENGINE")]
    pub pdf_engine: Option<EngineArg>,
    /// Kill pandoc after this many seconds.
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
    /// Let pandoc fetch `http` and `https` images (off by default: only
    /// images below the input file's directory are embedded).
    #[arg(long)]
    pub allow_remote_images: bool,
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
