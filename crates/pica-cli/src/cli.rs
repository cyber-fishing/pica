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
    /// Inspect the live Pica desktop control plane (or report offline status).
    Status(StatusArgs),
    /// Manage the persistent background Pica workspace daemon.
    Daemon(DaemonArgs),
    /// Stream live workspace, document, save, and review events as NDJSON.
    Watch(WatchArgs),
    /// Open a folder or file in the running Pica desktop window.
    Open(OpenArgs),
    /// Control the running Pica desktop UI (tabs, focus, save, projection, caret, layout audit).
    Ui(UiArgs),
    /// Inspect or customize Pica's accent palette, font families, and syntax block styles.
    Style(StyleArgs),
    /// List configured AI publishing templates and export prompt + Pica syntax cheat-sheets.
    Prompt(PromptArgs),
    /// Manage the local glossary vault (`.pica-glossary/`), search terms, and validate references.
    Glossary(GlossaryArgs),
    /// Validate, publish, version, open, and diff pure-Markdown artifacts.
    Artifact(ArtifactArgs),
    /// List, enable, or disable official plugins, Layer 0 packs, and Layer 1 sandbox plugins.
    Plugins(PluginsArgs),
    /// Read and edit Markdown documents via Pica's lossless CST (live-first, headless fallback).
    Doc(DocArgs),
    /// Inspect and decide pending Agent Review Center proposals in the running desktop.
    Proposal(ProposalArgs),
    /// Invoke any control-plane command directly with JSON arguments.
    Call(CallArgs),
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
    /// Content-addressed incremental backup and multi-device sync (Local, S3/R2/OSS, WebDAV).
    Backup(BackupArgs),
    /// Inspect, garbage-collect, and assign publish URLs for the unified media vault (`.pica-assets`).
    Media(MediaArgs),
    /// Remove empty folders (including nested empty chains and `.DS_Store`-only folders) inside a workspace.
    Clean(CleanArgs),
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
    /// Apply routine edits into live memory for zero-friction inline Keep/Undo review;
    /// destructive renames and export overwrites still confirm first.
    InlineReview,
    /// Hold every write as a pre-commit proposal for a human to review.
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

impl ModeArg {
    /// Wire representation sent over live desktop IPC.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::InlineReview => "inline-review",
            Self::ReviewRequired => "review-required",
            Self::AutoApply => "auto-apply",
        }
    }
}

/// Shared connection and output flags for live/headless control-plane commands.
#[derive(Clone, Debug, Args)]
pub struct ControlConnArgs {
    /// Workspace directory (default: current directory).
    #[arg(long, global = true, value_name = "DIR", default_value = ".")]
    pub workspace: PathBuf,
    /// Force disk-backed headless execution even when Pica desktop is running.
    #[arg(long, global = true, conflicts_with = "live")]
    pub headless: bool,
    /// Require the running Pica desktop; fail instead of falling back to headless mode.
    #[arg(long, global = true)]
    pub live: bool,
    /// Write policy (`read-only`, `review-required`, `auto-apply`).
    #[arg(long, global = true, value_enum)]
    pub mode: Option<ModeArg>,
    /// Caller identity recorded in edit attribution and Agent Review history.
    #[arg(long, global = true, value_name = "NAME", default_value = "pica-cli")]
    pub client: String,
    /// Emit machine-readable JSON output.
    #[arg(long, global = true)]
    pub json: bool,
    /// Override the Unix IPC socket directory (defaults to the current user's desktop socket).
    #[arg(long, global = true, value_name = "DIR", hide = true)]
    pub ipc_dir: Option<PathBuf>,
}

/// Arguments of `pica status`.
#[derive(Debug, Args)]
pub struct StatusArgs {
    /// Workspace directory to report if desktop is offline (default: current directory).
    #[arg(long, value_name = "DIR", default_value = ".")]
    pub workspace: PathBuf,
    /// Emit machine-readable JSON output.
    #[arg(long)]
    pub json: bool,
    /// Override the IPC socket directory.
    #[arg(long, value_name = "DIR", hide = true)]
    pub ipc_dir: Option<PathBuf>,
}

/// Arguments of `pica daemon`.
#[derive(Debug, Args)]
pub struct DaemonArgs {
    /// Emit machine-readable JSON output.
    #[arg(long, global = true)]
    pub json: bool,
    /// Override the IPC directory (defaults to the current user's runtime directory).
    #[arg(long, global = true, value_name = "DIR", hide = true)]
    pub ipc_dir: Option<PathBuf>,
    /// Daemon lifecycle action.
    #[command(subcommand)]
    pub action: DaemonAction,
}

/// Background daemon lifecycle subcommands (`pica daemon ...`).
#[derive(Debug, Subcommand)]
pub enum DaemonAction {
    /// Start the background daemon (detached) and optionally pre-warm a workspace.
    Start {
        /// Optional workspace directory to pre-warm immediately.
        #[arg(long, value_name = "DIR")]
        workspace: Option<PathBuf>,
    },
    /// Report whether the background daemon is running and list warmed workspaces.
    Status {
        /// Optional workspace directory context.
        #[arg(long, value_name = "DIR")]
        workspace: Option<PathBuf>,
    },
    /// Stop the running background daemon cleanly.
    Stop,
    /// Run the daemon in the foreground (internal entry point spawned by `start`).
    #[command(hide = true)]
    Serve {
        /// Optional workspace directory to pre-warm on startup.
        #[arg(long, value_name = "DIR")]
        workspace: Option<PathBuf>,
    },
}

/// Arguments of `pica watch`.
#[derive(Debug, Args)]
pub struct WatchArgs {
    /// Workspace directory to watch (default: current directory).
    #[arg(long, value_name = "DIR", default_value = ".")]
    pub workspace: PathBuf,
    /// Stream newline-delimited JSON (NDJSON) events.
    #[arg(long)]
    pub json: bool,
    /// Exit cleanly after emitting the first event.
    #[arg(long)]
    pub once: bool,
    /// Optional maximum duration to watch in seconds before exiting cleanly.
    #[arg(long, value_name = "SECONDS")]
    pub timeout: Option<u64>,
    /// Poll interval in milliseconds (default: 100).
    #[arg(long, value_name = "MS", default_value_t = 100)]
    pub interval_ms: u64,
    /// Override the IPC directory.
    #[arg(long, value_name = "DIR", hide = true)]
    pub ipc_dir: Option<PathBuf>,
}

/// Arguments of `pica open`.
#[derive(Debug, Args)]
pub struct OpenArgs {
    /// File or workspace folder to open in the running Pica desktop.
    #[arg(value_name = "PATH")]
    pub path: PathBuf,
    /// Emit machine-readable JSON output.
    #[arg(long)]
    pub json: bool,
    /// Override the Unix IPC socket directory.
    #[arg(long, value_name = "DIR", hide = true)]
    pub ipc_dir: Option<PathBuf>,
}

/// Arguments of `pica ui`.
#[derive(Debug, Args)]
pub struct UiArgs {
    /// Shared connection and output flags.
    #[command(flatten)]
    pub conn: ControlConnArgs,
    /// Live UI action to perform.
    #[command(subcommand)]
    pub action: UiAction,
}

/// Live UI subcommands (`pica ui ...`).
#[derive(Debug, Subcommand)]
pub enum UiAction {
    /// Focus the running Pica desktop window (and optionally activate a document path).
    Focus {
        /// Optional workspace-relative document path to activate.
        #[arg(value_name = "PATH")]
        path: Option<String>,
    },
    /// Save the active document, a named document, or all dirty documents.
    Save {
        /// Optional workspace-relative path (defaults to the active document).
        #[arg(value_name = "PATH", conflicts_with = "all")]
        path: Option<String>,
        /// Save every dirty document open in the desktop.
        #[arg(long)]
        all: bool,
    },
    /// Close the active tab or a named document tab.
    Close {
        /// Optional workspace-relative path (defaults to the active document).
        #[arg(value_name = "PATH")]
        path: Option<String>,
        /// Discard unsaved edits without prompting.
        #[arg(long)]
        force: bool,
    },
    /// Switch the active editor's Markdown projection (`live`, `raw`, or `toggle`).
    Projection {
        /// Target projection mode.
        #[arg(value_enum, default_value = "toggle")]
        mode: ProjectionArg,
    },
    /// Inspect the active editor's path, revision, cursor, selection, and heading slug.
    Context,
    /// Inspect live viewport, stylesheet geometry invariants, and rich-island telemetry.
    Audit,
    /// List pending inline Agent changes grouped by file across the live desktop.
    Changes,
    /// Confirm and keep pending inline Agent changes (all, one file, or one hunk ID).
    Keep {
        /// Keep changes in a single workspace-relative file.
        #[arg(long, value_name = "PATH", conflicts_with = "id")]
        file: Option<String>,
        /// Keep one specific inline change hunk ID.
        #[arg(long, value_name = "ID")]
        id: Option<u64>,
    },
    /// Revert pending inline Agent changes back to pre-Agent text (all, one file, or one hunk ID).
    Revert {
        /// Revert changes in a single workspace-relative file.
        #[arg(long, value_name = "PATH", conflicts_with = "id")]
        file: Option<String>,
        /// Revert one specific inline change hunk ID.
        #[arg(long, value_name = "ID")]
        id: Option<u64>,
    },
    /// Open a document in the live desktop and scroll the caret to a heading or byte offset.
    Reveal {
        /// Workspace-relative Markdown path.
        #[arg(value_name = "PATH")]
        path: String,
        /// Heading slug from `pica doc outline`.
        #[arg(long, conflicts_with = "offset")]
        section: Option<String>,
        /// UTF-8 byte offset inside the document.
        #[arg(long)]
        offset: Option<usize>,
    },
}

/// Arguments of `pica plugins`.
#[derive(Debug, Args)]
pub struct PluginsArgs {
    /// Emit machine-readable JSON output.
    #[arg(long, global = true)]
    pub json: bool,
    /// Override the user config directory containing `settings.toml` (defaults to `PICA_CONFIG_DIR` or platform config dir).
    #[arg(long, global = true, value_name = "DIR")]
    pub config_dir: Option<PathBuf>,
    /// Override the Unix IPC socket directory for live desktop notification.
    #[arg(long, global = true, value_name = "DIR", hide = true)]
    pub ipc_dir: Option<PathBuf>,
    /// Plugin action to run.
    #[command(subcommand)]
    pub action: PluginsAction,
}

/// Plugin management subcommands (`pica plugins ...`).
#[derive(Debug, Subcommand)]
pub enum PluginsAction {
    /// List official built-in plugins, Layer 0 TOML packs, and Layer 1 sandbox plugins.
    List {
        /// Optional workspace directory to also scan `.pica-packs/`.
        #[arg(long, value_name = "DIR")]
        workspace: Option<PathBuf>,
    },
    /// Enable a plugin or Layer 0 pack in `settings.toml`.
    Enable {
        /// Stable plugin or pack identifier.
        #[arg(value_name = "ID")]
        id: String,
    },
    /// Disable a plugin or Layer 0 pack in `settings.toml`.
    Disable {
        /// Stable plugin or pack identifier.
        #[arg(value_name = "ID")]
        id: String,
    },
}

/// Arguments of `pica style`.
#[derive(Debug, Args)]
pub struct StyleArgs {
    /// Emit machine-readable JSON output.
    #[arg(long, global = true)]
    pub json: bool,
    /// Preview resulting style changes without persisting `settings.toml` or notifying desktop.
    #[arg(long, global = true)]
    pub dry_run: bool,
    /// Override the user config directory containing `settings.toml` (defaults to `PICA_CONFIG_DIR` or platform config dir).
    #[arg(long, global = true, value_name = "DIR", hide = true)]
    pub config_dir: Option<PathBuf>,
    /// Override the Unix IPC socket directory for live desktop notification.
    #[arg(long, global = true, value_name = "DIR", hide = true)]
    pub ipc_dir: Option<PathBuf>,
    /// Style action to run.
    #[command(subcommand)]
    pub action: StyleAction,
}

/// Declarative style & typography subcommands (`pica style ...`).
#[derive(Debug, Subcommand)]
pub enum StyleAction {
    /// Inspect the active accent palette, font families, and `[styles.*]` overrides.
    Get {
        /// Emit a portable `[styles]` TOML snippet instead of summary text/JSON.
        #[arg(long)]
        toml: bool,
    },
    /// List all curated built-in non-green style presets.
    Presets,
    /// Apply one curated style preset (`default`, `technical`, `academic`, `warm-reading`, `focus-contrast`).
    Preset {
        /// Preset name.
        #[arg(value_name = "NAME")]
        name: String,
    },
    /// Set a single style or typography field (`accent`, `theme`, `typography.<field>`, or `<target>.<property>`).
    Set {
        /// Dotted field path (e.g. `accent`, `strong.color`, `h1.border_left`, `typography.font_family`).
        #[arg(value_name = "KEY")]
        key: String,
        /// Value to assign (pass `default` or `none` to reset an optional override).
        #[arg(value_name = "VALUE")]
        value: String,
    },
    /// Reset one syntax target (e.g. `strong`, `h1`) or all styles & custom fonts back to defaults.
    Reset {
        /// Optional syntax target to reset (omit to reset all styles and accent).
        #[arg(value_name = "TARGET")]
        target: Option<String>,
    },
}

/// Projection mode argument for `pica ui projection`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum ProjectionArg {
    /// Live WYSIWYG preview projection.
    Live,
    /// Raw Markdown source projection.
    Raw,
    /// Locked read-only rendered projection.
    Reading,
    /// Cycle between live, raw, and reading.
    Toggle,
}

impl ProjectionArg {
    /// Wire value for `ui_projection`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Raw => "raw",
            Self::Reading => "reading",
            Self::Toggle => "toggle",
        }
    }
}

/// Section edit operation for `pica doc edit-section`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum SectionOpArg {
    /// Replace the section body (keeping the heading).
    Replace,
    /// Append to the end of the section.
    Append,
    /// Insert immediately after the heading line.
    Prepend,
    /// Insert after the entire section as a sibling.
    InsertAfter,
}

impl SectionOpArg {
    /// Wire value expected by `doc_edit_section`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Replace => "replace",
            Self::Append => "append",
            Self::Prepend => "prepend",
            Self::InsertAfter => "insert_after",
        }
    }
}

/// Arguments of `pica doc`.
#[derive(Debug, Args)]
pub struct DocArgs {
    /// Shared connection and output flags.
    #[command(flatten)]
    pub conn: ControlConnArgs,
    /// Document command to run.
    #[command(subcommand)]
    pub action: DocAction,
}

/// Arguments of `pica doc metadata`.
#[derive(Debug, Args)]
pub struct MetadataArgs {
    /// Metadata action to run.
    #[command(subcommand)]
    pub action: MetadataAction,
}

/// Metadata inspection and suggestion subcommands (`pica doc metadata ...`).
#[derive(Debug, Subcommand)]
pub enum MetadataAction {
    /// Inspect frontmatter and suggest canonical title, summary, slug, and workspace tags via CST.
    Suggest {
        /// Workspace-relative Markdown path.
        #[arg(value_name = "PATH")]
        path: String,
        /// Maximum number of tags to suggest (default: 6).
        #[arg(long)]
        max_tags: Option<usize>,
    },
    /// Read leading YAML/TOML frontmatter as structured JSON.
    Get {
        /// Workspace-relative Markdown path.
        #[arg(value_name = "PATH")]
        path: String,
    },
}

/// Semantic document subcommands (`pica doc ...`).
#[derive(Debug, Subcommand)]
pub enum DocAction {
    /// List files and folders inside the workspace (or one subdirectory).
    List {
        /// Optional workspace-relative subdirectory.
        #[arg(value_name = "DIR")]
        dir: Option<String>,
    },
    /// List workspace frontmatter and inline `#tag`s with usage frequencies via CST.
    Tags {
        /// Optional maximum number of tags to return.
        #[arg(long)]
        limit: Option<usize>,
        /// Optional case-insensitive tag prefix filter (e.g. `area/`).
        #[arg(long)]
        prefix: Option<String>,
    },
    /// Output the active section, surrounding context, and referenced local images in exact CST reading order.
    Context {
        /// Workspace-relative path (optional when live desktop has an active document).
        #[arg(value_name = "PATH")]
        path: Option<String>,
        /// Target heading slug from `pica doc outline`.
        #[arg(long, conflicts_with = "line")]
        section: Option<String>,
        /// Target 1-based line number to resolve enclosing section.
        #[arg(long)]
        line: Option<u64>,
        /// Number of surrounding top-level blocks before and after the active section (default: 2).
        #[arg(long)]
        window: Option<usize>,
        /// Base64-encode local in-workspace images inside multimodal segments.
        #[arg(long)]
        embed_images: bool,
    },
    /// Inspect or suggest frontmatter metadata reusing workspace tags.
    Metadata(MetadataArgs),
    /// Read a Markdown document with its opaque revision token.
    Read {
        /// Workspace-relative path.
        #[arg(value_name = "PATH")]
        path: String,
        /// Read only one heading section by slug.
        #[arg(long)]
        section: Option<String>,
        /// 1-based inclusive start line (requires `--end-line`).
        #[arg(long, requires = "end_line")]
        start_line: Option<u64>,
        /// 1-based inclusive end line (requires `--start-line`).
        #[arg(long, requires = "start_line")]
        end_line: Option<u64>,
        /// Return strict document-order multimodal segments (`text`, `image`, `math`, `table`).
        #[arg(long)]
        multimodal: bool,
        /// Base64-encode local in-workspace images (implies `--multimodal`).
        #[arg(long)]
        embed_images: bool,
    },
    /// Search Markdown documents with structured heading breadcrumbs, section slugs, and section images.
    Search {
        /// Plain text or regex pattern to search for.
        #[arg(value_name = "QUERY")]
        query: String,
        /// Treat `QUERY` as a regular expression.
        #[arg(long)]
        regex: bool,
        /// Enable case-sensitive matching.
        #[arg(long)]
        case_sensitive: bool,
        /// Match whole words only.
        #[arg(long)]
        whole_word: bool,
        /// Maximum number of matches to return (1..=200).
        #[arg(long)]
        limit: Option<u64>,
    },
    /// List headings, slugs, levels, and byte ranges from the lossless CST.
    Outline {
        /// Workspace-relative path.
        #[arg(value_name = "PATH")]
        path: String,
    },
    /// Return the Pandoc JSON AST (API 1.23.1) built from Pica's CST.
    Ast {
        /// Workspace-relative path.
        #[arg(value_name = "PATH")]
        path: String,
    },
    /// Read leading YAML/TOML frontmatter as structured JSON.
    Frontmatter {
        /// Workspace-relative path.
        #[arg(value_name = "PATH")]
        path: String,
    },
    /// List incoming links pointing to a document across the workspace.
    Backlinks {
        /// Workspace-relative path.
        #[arg(value_name = "PATH")]
        path: String,
    },
    /// List structural, semantic, and lint diagnostics plus available quick fixes.
    Diagnostics {
        /// Workspace-relative path.
        #[arg(value_name = "PATH")]
        path: String,
    },
    /// Create (or overwrite) a Markdown document.
    Create {
        /// Workspace-relative path.
        #[arg(value_name = "PATH")]
        path: String,
        /// Inline Markdown content.
        #[arg(long, conflicts_with_all = ["content_file", "stdin"])]
        content: Option<String>,
        /// Read Markdown content from a file.
        #[arg(long, value_name = "FILE", conflicts_with = "stdin")]
        content_file: Option<PathBuf>,
        /// Read Markdown content from standard input.
        #[arg(long)]
        stdin: bool,
        /// Allow overwriting an existing file.
        #[arg(long)]
        overwrite: bool,
        /// Expected revision when overwriting an existing file.
        #[arg(long)]
        revision: Option<u64>,
        /// Preview the planned change without writing to disk or live buffers.
        #[arg(long)]
        dry_run: bool,
    },
    /// Apply one or more structured range edits atomically.
    Edit {
        /// Workspace-relative path.
        #[arg(value_name = "PATH")]
        path: String,
        /// Revision token returned by `pica doc read` (required in live mode).
        #[arg(long)]
        revision: Option<u64>,
        /// JSON array of `{ "range": ..., "replacement": ... }` edits.
        #[arg(long, value_name = "JSON")]
        edits_json: String,
        /// Preview the exact diff without mutating disk or live buffers.
        #[arg(long)]
        dry_run: bool,
    },
    /// Insert Markdown text at a UTF-8 byte offset or 1-based line number.
    Insert {
        /// Workspace-relative path.
        #[arg(value_name = "PATH")]
        path: String,
        /// Revision token returned by `pica doc read` (required in live mode).
        #[arg(long)]
        revision: Option<u64>,
        /// UTF-8 byte offset at which to insert.
        #[arg(long, conflicts_with = "line")]
        offset: Option<usize>,
        /// 1-based line number (column 0) at which to insert.
        #[arg(long)]
        line: Option<u64>,
        /// Inline Markdown payload.
        #[arg(long, conflicts_with_all = ["text_file", "stdin"])]
        text: Option<String>,
        /// Read payload from a file.
        #[arg(long, value_name = "FILE", conflicts_with = "stdin")]
        text_file: Option<PathBuf>,
        /// Read payload from standard input.
        #[arg(long)]
        stdin: bool,
        /// Preview the exact diff without mutating disk or live buffers.
        #[arg(long)]
        dry_run: bool,
    },
    /// Replace a UTF-8 byte range or 1-based line range atomically.
    Replace {
        /// Workspace-relative path.
        #[arg(value_name = "PATH")]
        path: String,
        /// Revision token returned by `pica doc read` (required in live mode).
        #[arg(long)]
        revision: Option<u64>,
        /// Half-open UTF-8 start byte offset (requires `--end`).
        #[arg(long, requires = "end", conflicts_with_all = ["start_line", "end_line"])]
        start: Option<usize>,
        /// Half-open UTF-8 end byte offset (requires `--start`).
        #[arg(long, requires = "start", conflicts_with_all = ["start_line", "end_line"])]
        end: Option<usize>,
        /// 1-based start line (requires `--end-line`).
        #[arg(long, requires = "end_line")]
        start_line: Option<u64>,
        /// 1-based end line (exclusive end line or inclusive line start; requires `--start-line`).
        #[arg(long, requires = "start_line")]
        end_line: Option<u64>,
        /// Inline replacement text.
        #[arg(long, conflicts_with_all = ["text_file", "stdin"])]
        text: Option<String>,
        /// Read replacement text from a file.
        #[arg(long, value_name = "FILE", conflicts_with = "stdin")]
        text_file: Option<PathBuf>,
        /// Read replacement text from standard input.
        #[arg(long)]
        stdin: bool,
        /// Preview the exact diff without mutating disk or live buffers.
        #[arg(long)]
        dry_run: bool,
    },
    /// Delete a UTF-8 byte range or 1-based line range atomically.
    Delete {
        /// Workspace-relative path.
        #[arg(value_name = "PATH")]
        path: String,
        /// Revision token returned by `pica doc read` (required in live mode).
        #[arg(long)]
        revision: Option<u64>,
        /// Half-open UTF-8 start byte offset (requires `--end`).
        #[arg(long, requires = "end", conflicts_with_all = ["start_line", "end_line"])]
        start: Option<usize>,
        /// Half-open UTF-8 end byte offset (requires `--start`).
        #[arg(long, requires = "start", conflicts_with_all = ["start_line", "end_line"])]
        end: Option<usize>,
        /// 1-based start line (requires `--end-line`).
        #[arg(long, requires = "end_line")]
        start_line: Option<u64>,
        /// 1-based end line (requires `--start-line`).
        #[arg(long, requires = "start_line")]
        end_line: Option<u64>,
        /// Preview the exact diff without mutating disk or live buffers.
        #[arg(long)]
        dry_run: bool,
    },
    /// Edit a heading section atomically (`replace`, `append`, `prepend`, `insert-after`).
    EditSection {
        /// Workspace-relative path.
        #[arg(value_name = "PATH")]
        path: String,
        /// Revision token returned by `pica doc read` (required in live mode; optional in one-shot headless mode).
        #[arg(long)]
        revision: Option<u64>,
        /// Heading slug returned by `pica doc outline`.
        #[arg(long)]
        section: String,
        /// Section edit operation.
        #[arg(long, value_enum, default_value = "replace")]
        op: SectionOpArg,
        /// Inline Markdown payload.
        #[arg(long, conflicts_with_all = ["markdown_file", "stdin"])]
        markdown: Option<String>,
        /// Read Markdown payload from a file.
        #[arg(long, value_name = "FILE", conflicts_with = "stdin")]
        markdown_file: Option<PathBuf>,
        /// Read Markdown payload from standard input.
        #[arg(long)]
        stdin: bool,
        /// Preview the exact diff without mutating disk or live buffers.
        #[arg(long)]
        dry_run: bool,
    },
    /// Patch or remove YAML/TOML frontmatter fields atomically.
    SetFrontmatter {
        /// Workspace-relative path.
        #[arg(value_name = "PATH")]
        path: String,
        /// Revision token returned by `pica doc read` or `pica doc frontmatter` (required in live mode).
        #[arg(long)]
        revision: Option<u64>,
        /// Set frontmatter `title`.
        #[arg(long)]
        title: Option<String>,
        /// Set frontmatter `summary`.
        #[arg(long)]
        summary: Option<String>,
        /// Set frontmatter `slug`.
        #[arg(long)]
        slug: Option<String>,
        /// Set frontmatter `tags` (repeatable or comma-separated).
        #[arg(long = "tags", value_delimiter = ',')]
        tags: Vec<String>,
        /// JSON object of key/value pairs to set or update.
        #[arg(long, value_name = "JSON")]
        patch_json: Option<String>,
        /// Frontmatter keys to remove (repeatable).
        #[arg(long = "remove", value_name = "KEY")]
        remove_keys: Vec<String>,
        /// Preview the exact diff without mutating disk or live buffers.
        #[arg(long)]
        dry_run: bool,
    },
    /// Apply all safe VML lint fixes to a document atomically.
    Fix {
        /// Workspace-relative path.
        #[arg(value_name = "PATH")]
        path: String,
        /// Revision token returned by `pica doc read` or `pica doc diagnostics` (required in live mode).
        #[arg(long)]
        revision: Option<u64>,
        /// Preview the exact diff without mutating disk or live buffers.
        #[arg(long)]
        dry_run: bool,
    },
    /// Rename or move a Markdown document and rewrite workspace references via CST.
    #[command(visible_alias = "move")]
    Rename {
        /// Current workspace-relative path.
        #[arg(value_name = "FROM")]
        from: String,
        /// Destination workspace-relative path.
        #[arg(value_name = "TO")]
        to: String,
        /// Move the file without rewriting incoming/outgoing Markdown links.
        #[arg(long)]
        no_update_links: bool,
        /// Proceed even if some workspace Markdown files cannot be read.
        #[arg(long)]
        allow_incomplete: bool,
        /// Preview the rename and link updates without mutating disk or live buffers.
        #[arg(long)]
        dry_run: bool,
    },
}

/// Arguments of `pica proposal`.
#[derive(Debug, Args)]
pub struct ProposalArgs {
    /// Shared connection and output flags.
    #[command(flatten)]
    pub conn: ControlConnArgs,
    /// Proposal review action.
    #[command(subcommand)]
    pub action: ProposalAction,
}

/// Review Center proposal subcommands (`pica proposal ...`).
#[derive(Debug, Subcommand)]
pub enum ProposalAction {
    /// List pending proposals awaiting review in the running desktop.
    List,
    /// Show the exact diff hunks of one pending proposal.
    Show {
        /// Numeric proposal id.
        #[arg(value_name = "ID")]
        id: u64,
        /// Optional pagination cursor returned by a previous `show` call.
        #[arg(long)]
        cursor: Option<String>,
    },
    /// Accept and apply a pending proposal into the live desktop buffer.
    Accept {
        /// Numeric proposal id.
        #[arg(value_name = "ID")]
        id: u64,
        /// Optional SHA-256 plan hash to verify before applying.
        #[arg(long)]
        plan_hash: Option<String>,
    },
    /// Reject and discard a pending proposal.
    Reject {
        /// Numeric proposal id.
        #[arg(value_name = "ID")]
        id: u64,
    },
}

/// Arguments of `pica call`.
#[derive(Debug, Args)]
pub struct CallArgs {
    /// Control-plane command name (e.g. `doc_apply_edits`, `doc_edit_table`, `ui_status`).
    #[arg(value_name = "COMMAND")]
    pub command: String,
    /// JSON object of arguments (defaults to `{}`).
    #[arg(long, value_name = "JSON")]
    pub args_json: Option<String>,
    /// Preview write operations without mutating disk or live buffers.
    #[arg(long)]
    pub dry_run: bool,
    /// Shared connection and output flags.
    #[command(flatten)]
    pub conn: ControlConnArgs,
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
    /// Preview formatting diffs without modifying disk.
    #[arg(long, conflicts_with = "write")]
    pub dry_run: bool,
    /// Emit machine-readable JSON output.
    #[arg(long)]
    pub json: bool,
    /// Markdown paths inside the workspace. Without --check, --dry-run, or --write,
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
    /// List the files that would be written and stop.
    #[arg(long)]
    pub dry_run: bool,
    /// Emit machine-readable JSON output.
    #[arg(long)]
    pub json: bool,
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
    /// Build and show the publish plan without pushing to the remote.
    #[arg(long)]
    pub dry_run: bool,
    /// Emit machine-readable JSON output.
    #[arg(long)]
    pub json: bool,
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

/// Arguments for `pica backup`.
#[derive(Debug, Args)]
pub struct BackupArgs {
    /// Workspace directory (defaults to current working directory).
    #[arg(long, global = true, default_value = ".")]
    pub workspace: PathBuf,
    /// Output format (`text` or `json`).
    #[arg(long, global = true, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
    /// Backup subcommand.
    #[command(subcommand)]
    pub action: BackupAction,
}

/// Conflict policy CLI flag for `pica backup sync`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub enum ConflictPolicyArg {
    /// Preserve local file and save remote copy beside it (`*.sync-conflict-*`).
    #[default]
    KeepBoth,
    /// Keep local version and overwrite remote in merged snapshot.
    KeepLocal,
    /// Replace local file with remote version.
    TakeRemote,
}

/// Subcommands under `pica backup`.
#[derive(Debug, Subcommand)]
pub enum BackupAction {
    /// Initialize `.pica-sync.toml` for Local, S3/R2/OSS, or WebDAV storage.
    Init {
        /// Storage backend type (`local`, `s3`, or `webdav`).
        #[arg(long)]
        backend: String,
        /// Target folder path (when `--backend local`).
        #[arg(long)]
        path: Option<PathBuf>,
        /// S3 endpoint URL (e.g. `https://<acct>.r2.cloudflarestorage.com`).
        #[arg(long)]
        endpoint: Option<String>,
        /// S3 region (e.g. `auto`, `cn-hangzhou`, `us-east-1`).
        #[arg(long, default_value = "auto")]
        region: String,
        /// S3 bucket name.
        #[arg(long)]
        bucket: Option<String>,
        /// Optional S3 key prefix inside bucket.
        #[arg(long, default_value = "")]
        prefix: String,
        /// S3 Access Key ID (Secret Access Key comes from `PICA_SYNC_SECRET_KEY` or OS Keychain).
        #[arg(long)]
        access_key: Option<String>,
        /// WebDAV server base URL (e.g. `https://dav.jianguoyun.com/dav/`).
        #[arg(long)]
        url: Option<String>,
        /// WebDAV username (password comes from `PICA_SYNC_WEBDAV_PASSWORD` or OS Keychain).
        #[arg(long)]
        username: Option<String>,
        /// WebDAV folder path under `--url`.
        #[arg(long, default_value = "PicaBackup")]
        root_path: String,
        /// Enable client-side ChaCha20-Poly1305 end-to-end encryption.
        #[arg(long)]
        encrypted: bool,
    },
    /// Show pending local and remote changes without mutating anything.
    Status,
    /// Run a deduplicated incremental backup snapshot.
    Run {
        /// Optional human-readable snapshot note.
        #[arg(long, default_value = "")]
        note: String,
    },
    /// Run a 3-way bidirectional sync between this workspace and the remote repository.
    Sync {
        /// How to resolve files modified on both devices.
        #[arg(long, value_enum, default_value_t = ConflictPolicyArg::KeepBoth)]
        conflicts: ConflictPolicyArg,
        /// Optional snapshot note if local changes are published.
        #[arg(long, default_value = "Sync")]
        note: String,
    },
    /// List historical backup snapshots newest-first.
    List,
    /// Restore a single file or an entire historical snapshot into the workspace.
    Restore {
        /// Snapshot ID from `pica backup list`.
        snapshot_id: String,
        /// Optional workspace-relative path to restore only one file.
        #[arg(long)]
        file: Option<String>,
    },
    /// Prune old snapshots and delete unreferenced media/document blobs.
    Gc {
        /// Number of newest snapshots to keep.
        #[arg(long)]
        keep: Option<usize>,
    },
}

/// Arguments of `pica media`.
#[derive(Debug, Args)]
pub struct MediaArgs {
    /// Workspace root containing the media vault (default: current directory).
    #[arg(long, value_name = "DIR", default_value = ".")]
    pub workspace: PathBuf,
    /// Managed vault directory inside the workspace (default: `.pica-assets`).
    #[arg(long, value_name = "DIR", default_value = ".pica-assets")]
    pub vault: String,
    /// Output format (`text` or `json`).
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
    /// Shorthand for `--format json`.
    #[arg(long, global = true)]
    pub json: bool,
    /// Media vault action to run.
    #[command(subcommand)]
    pub action: MediaAction,
}

/// Subcommands under `pica media`.
#[derive(Debug, Subcommand)]
pub enum MediaAction {
    /// Audit managed images, audio, and video against all Markdown notes via lossless CST.
    Status,
    /// Remove unreferenced orphan media files from the vault and compact `ledger.json`.
    Gc {
        /// Skip unreferenced files modified more recently than this many seconds ago.
        #[arg(long, default_value_t = 0)]
        min_age_secs: u64,
        /// Preview which files would be removed without deleting anything.
        #[arg(long)]
        dry_run: bool,
    },
    /// Assign a published public/CDN HTTPS URL to a unique media `asset_id` (`sha256:...`).
    SetUrl {
        /// Unique asset identifier from `pica media status --format json` (`sha256:<64-hex>`).
        asset_id: String,
        /// Public `https://` or `http://` URL to associate with this asset.
        url: String,
        /// Publish profile key inside `ledger.json` (default: `default`).
        #[arg(long, default_value = "default")]
        profile: String,
        /// Preview the URL mapping without modifying `ledger.json`.
        #[arg(long)]
        dry_run: bool,
    },
    /// Consolidate scattered images, audio, and video referenced by Markdown notes into `.pica-assets/` and rewrite links cleanly via CST.
    Collect {
        /// Leave original scattered files on disk instead of moving them to OS Trash.
        #[arg(long, conflicts_with = "delete_originals")]
        keep_originals: bool,
        /// Permanently delete original scattered files instead of moving them to OS Trash.
        #[arg(long, conflicts_with = "keep_originals")]
        delete_originals: bool,
        /// Preview which scattered media files and notes would be updated without modifying disk.
        #[arg(long)]
        dry_run: bool,
    },
}

/// Arguments of `pica clean`.
#[derive(Debug, Args)]
pub struct CleanArgs {
    /// Workspace root to prune empty directories inside (default: current directory).
    #[arg(long, value_name = "DIR", default_value = ".")]
    pub workspace: PathBuf,
    /// Preview which empty folders would be removed without touching disk.
    #[arg(long)]
    pub dry_run: bool,
    /// Output format (`text` or `json`).
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
    /// Shorthand for `--format json`.
    #[arg(long)]
    pub json: bool,
}

/// Arguments of `pica prompt`.
#[derive(Debug, Args)]
pub struct PromptArgs {
    /// Emit machine-readable JSON output.
    #[arg(long, global = true)]
    pub json: bool,
    /// Override the user config directory containing `settings.toml` (defaults to `PICA_CONFIG_DIR` or platform config dir).
    #[arg(long, global = true, value_name = "DIR", hide = true)]
    pub config_dir: Option<PathBuf>,
    /// Prompt template action to run.
    #[command(subcommand)]
    pub action: PromptAction,
}

/// Subcommands under `pica prompt`.
#[derive(Debug, Subcommand)]
pub enum PromptAction {
    /// List all configured AI publish templates with ID, name, description, and target path pattern.
    List,
    /// Output a template's full prompt plus an active Pica enhanced-syntax cheat-sheet.
    Show {
        /// Template slug ID (e.g. `daily-brief`, `tech-research`, `paper-reading`, `meeting-notes`).
        #[arg(value_name = "TEMPLATE")]
        template: String,
        /// Optional workspace directory to inspect active workspace conventions (such as `.pica-glossary.md`).
        #[arg(long, value_name = "DIR")]
        workspace: Option<PathBuf>,
    },
}

/// Arguments of `pica artifact`.
#[derive(Debug, Args)]
pub struct ArtifactArgs {
    /// Shared workspace, write-policy, live/headless, and JSON output flags.
    #[command(flatten)]
    pub conn: ControlConnArgs,
    /// Override the user config directory containing `settings.toml` (defaults to `PICA_CONFIG_DIR` or platform config dir).
    #[arg(long, global = true, value_name = "DIR", hide = true)]
    pub config_dir: Option<PathBuf>,
    /// Artifact action to run.
    #[command(subcommand)]
    pub action: ArtifactAction,
}

/// Subcommands under `pica artifact`.
#[derive(Debug, Subcommand)]
pub enum ArtifactAction {
    /// Validate a Markdown report against a template and publish (or version-update) it into the workspace.
    Publish {
        /// Optional Markdown file to publish (reads from stdin when omitted or `-`).
        #[arg(value_name = "FILE")]
        file: Option<PathBuf>,
        /// Explicitly read Markdown content from standard input.
        #[arg(long)]
        stdin: bool,
        /// Template slug ID configured in Pica Settings (see `pica prompt list`).
        #[arg(long, value_name = "TEMPLATE")]
        template: String,
        /// Optional title override (defaults to frontmatter `title`, first H1, or artifact ID).
        #[arg(long, value_name = "TITLE")]
        title: Option<String>,
        /// Stable artifact ID; publishing again with the same `--id` creates a new tracked revision.
        #[arg(long, value_name = "ARTIFACT_ID")]
        id: Option<String>,
        /// Open the published Markdown note in the running Pica desktop window with a subtle top toast.
        #[arg(long)]
        open: bool,
        /// Validate and preview target path / diff without writing any files or ledger entries.
        #[arg(long)]
        dry_run: bool,
    },
    /// List published artifacts tracked in the workspace ledger with version numbers and paths.
    List,
    /// Open a published artifact by ID in the running Pica desktop window.
    Open {
        /// Artifact ID from `pica artifact list`.
        #[arg(value_name = "ARTIFACT_ID")]
        id: String,
    },
    /// Show the unified text diff between the latest version and the previous version of an artifact.
    Diff {
        /// Artifact ID from `pica artifact list`.
        #[arg(value_name = "ARTIFACT_ID")]
        id: String,
    },
}

/// Arguments of `pica glossary`.
#[derive(Debug, Args)]
pub struct GlossaryArgs {
    /// What to do with the glossary vault.
    #[command(subcommand)]
    pub action: GlossaryAction,
}

/// Subcommands under `pica glossary`.
#[derive(Debug, Subcommand)]
pub enum GlossaryAction {
    /// List glossary terms from `.pica-glossary/`, `.pica-glossary.md`, and optional global vault.
    List(GlossaryListArgs),
    /// Search glossary terms across canonical names, aliases, tags, summaries, and personal notes.
    Search(GlossarySearchArgs),
    /// Look up one glossary term by canonical name or alias (returns `mastered` status & full note).
    Lookup(GlossaryLookupArgs),
    /// Create or update a term note inside `<workspace>/.pica-glossary/<slug>.md`.
    Add(GlossaryAddArgs),
    /// Check all `[[term:...]]` references in a Markdown file against document & vault definitions.
    Check(GlossaryCheckArgs),
}

/// Arguments of `pica glossary list`.
#[derive(Debug, Args)]
pub struct GlossaryListArgs {
    /// Workspace directory containing `.pica-glossary/` (default: current directory).
    #[arg(long, value_name = "DIR", default_value = ".")]
    pub workspace: PathBuf,
    /// Filter to terms carrying this tag.
    #[arg(long, value_name = "TAG")]
    pub tag: Option<String>,
    /// Show only terms marked as mastered.
    #[arg(long)]
    pub mastered: bool,
    /// Show only terms not yet mastered.
    #[arg(long)]
    pub unmastered: bool,
    /// Sort by most recently added/updated first.
    #[arg(long)]
    pub recent: bool,
    /// Maximum number of entries to return.
    #[arg(long, value_name = "N", value_parser = positive)]
    pub limit: Option<usize>,
    /// Emit machine-readable JSON.
    #[arg(long)]
    pub json: bool,
}

/// Arguments of `pica glossary search`.
#[derive(Debug, Args)]
pub struct GlossarySearchArgs {
    /// Search keyword (matches canonical term, aliases, tags, summary, and notes).
    #[arg(value_name = "QUERY")]
    pub query: String,
    /// Workspace directory containing `.pica-glossary/` (default: current directory).
    #[arg(long, value_name = "DIR", default_value = ".")]
    pub workspace: PathBuf,
    /// Maximum number of results to return.
    #[arg(long, value_name = "N", value_parser = positive)]
    pub limit: Option<usize>,
    /// Emit machine-readable JSON.
    #[arg(long)]
    pub json: bool,
}

/// Arguments of `pica glossary lookup`.
#[derive(Debug, Args)]
pub struct GlossaryLookupArgs {
    /// Canonical term name or alias to look up.
    #[arg(value_name = "TERM")]
    pub term: String,
    /// Workspace directory containing `.pica-glossary/` (default: current directory).
    #[arg(long, value_name = "DIR", default_value = ".")]
    pub workspace: PathBuf,
    /// Emit machine-readable JSON.
    #[arg(long)]
    pub json: bool,
}

/// Arguments of `pica glossary add`.
#[derive(Debug, Args)]
pub struct GlossaryAddArgs {
    /// Canonical term name.
    #[arg(long, value_name = "TERM")]
    pub term: String,
    /// Concise one-sentence definition.
    #[arg(long, value_name = "SUMMARY")]
    pub summary: String,
    /// Workspace directory containing `.pica-glossary/` (default: current directory).
    #[arg(long, value_name = "DIR", default_value = ".")]
    pub workspace: PathBuf,
    /// Comma-separated (or repeatable) aliases/abbreviations (e.g. `--aliases "KV Cache,键值缓存"`).
    #[arg(long, value_name = "A,B")]
    pub aliases: Vec<String>,
    /// Comma-separated (or repeatable) category tags (e.g. `--tags "llm,inference"`).
    #[arg(long, value_name = "T1,T2")]
    pub tags: Vec<String>,
    /// Workspace-relative source note path(s) where this term appeared (repeatable).
    #[arg(long, value_name = "PATH")]
    pub source: Vec<String>,
    /// Detailed Markdown study notes / examples for the file body.
    #[arg(long, value_name = "TEXT")]
    pub body: Option<String>,
    /// Mark this term as already mastered.
    #[arg(long)]
    pub mastered: bool,
    /// Preview the generated Markdown file and target path without writing to disk.
    #[arg(long)]
    pub dry_run: bool,
    /// Emit machine-readable JSON.
    #[arg(long)]
    pub json: bool,
}

/// Arguments of `pica glossary check`.
#[derive(Debug, Args)]
pub struct GlossaryCheckArgs {
    /// Markdown file to validate.
    #[arg(value_name = "FILE")]
    pub file: PathBuf,
    /// Workspace directory containing `.pica-glossary/` (default: current directory).
    #[arg(long, value_name = "DIR", default_value = ".")]
    pub workspace: PathBuf,
    /// Emit machine-readable JSON.
    #[arg(long)]
    pub json: bool,
}

/// Parses a whole number of at least 1.
fn positive(raw: &str) -> Result<usize, String> {
    match raw.parse::<usize>() {
        Ok(0) => Err("must be at least 1".to_owned()),
        Ok(value) => Ok(value),
        Err(error) => Err(error.to_string()),
    }
}
