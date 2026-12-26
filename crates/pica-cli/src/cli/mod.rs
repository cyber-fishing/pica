//! The command-line grammar, split by command domain.

mod comment;
mod config;
mod control;
mod doc;
mod export;
mod op;
mod workspace;

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};

pub use comment::{
    CommentAction, CommentAddArgs, CommentArgs, CommentListArgs, CommentReplyArgs,
    CommentStatusFilter, CommentThreadArgs,
};
pub use config::{
    ArtifactAction, ArtifactArgs, GlossaryAction, GlossaryAddArgs, GlossaryArgs, GlossaryCheckArgs,
    GlossaryListArgs, GlossaryLookupArgs, GlossarySearchArgs, PluginsAction, PluginsArgs,
    PromptAction, PromptArgs, SettingsCommandArgs, StyleAction, StyleArgs, WorkspaceJsonArgs,
};
#[cfg(feature = "dev-tools")]
pub use config::{StateGraphAction, StateGraphArgs, StateGraphTarget};
pub use control::{
    CallArgs, DaemonAction, DaemonArgs, IpcOutputArgs, OpenArgs, ProjectionArg, ProposalAction,
    ProposalArgs, StatusArgs, UiAction, UiArgs, WatchArgs,
};
pub use doc::{
    DocAction, DocArgs, MetadataAction, MetadataArgs, RangeArgs, SectionOpArg, TextPayloadArgs,
};
pub use export::{
    DryRunJsonArgs, ExportArgs, ExportSiteArgs, GlossaryModeArg, LinkPolicyArg, PublishSiteArgs,
    SiteBuildArgs, SiteTheme, TargetFormat,
};
pub use op::{OpAction, OpArgs, OpCowAction, OpTestSuite, SkillArgs};
pub use workspace::{
    BackupAction, BackupArgs, CheckArgs, CleanArgs, ConflictPolicyArg, FormatArgs, MediaAction,
    MediaArgs, SearchArgs, VerifyArgs,
};

const CLI_ABOUT: &str = concat!(
    "Pica v",
    env!("CARGO_PKG_VERSION"),
    ": local-first Markdown workbench & AI Agent CLI control plane."
);

const AI_AGENT_HELP: &str = concat!(
    "AI Agents (bound to Pica v",
    env!("CARGO_PKG_VERSION"),
    "):\n",
    "  If you are an AI agent using Pica, run `pica skill` first to load the\n",
    "  canonical SKILL.md bound strictly to Pica v",
    env!("CARGO_PKG_VERSION"),
    " (`pica --skill` is an alias).\n",
    "  Verify exact binary parity with `pica skill --expect-version ",
    env!("CARGO_PKG_VERSION"),
    "`.\n",
    "  Inspect live schemas via `pica op capabilities --json` and dry-run plans\n",
    "  in a zero-disk sandbox via `pica op test --json`."
);

/// Pica: a Markdown notes workbench on the command line.
#[derive(Debug, Parser)]
#[command(
    name = "pica",
    version,
    about = CLI_ABOUT,
    after_help = AI_AGENT_HELP,
    propagate_version = true
)]
pub struct Cli {
    /// Shorthand for `pica skill`: print the canonical version-pinned AI Agent skill (`SKILL.md`) and exit.
    #[arg(long)]
    pub skill: bool,
    /// What to do.
    #[command(subcommand)]
    pub command: Option<Command>,
}

/// The subcommands.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Print or install the canonical AI Agent skill (`SKILL.md`) bound strictly to this Pica version.
    Skill(SkillArgs),
    /// Inspect live capabilities, run zero-mutation CoW mock tests, and manage CoW branches.
    Op(OpArgs),
    /// Check GitHub for a newer stable Pica release, optionally saving the verified package.
    Update(UpdateArgs),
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
    /// Manage zero-intrusion W3C `TextQuoteSelector` comment threads in `.pica-comments/` without mutating `.md` files.
    Comment(CommentArgs),
    /// Inspect and decide pending Agent Review Center proposals in the running desktop.
    Proposal(ProposalArgs),
    /// Invoke any control-plane command directly with JSON arguments.
    Call(CallArgs),
    /// Report Markdown diagnostics (exit code 1 when any is an error).
    Check(CheckArgs),
    /// Format Markdown with the same CST rules as the desktop editor.
    Format(FormatArgs),
    /// Unified verification gate: Markdown + Lint + LaTeX + Mermaid + local links + custom syntax + format.
    Verify(VerifyArgs),
    /// Export one or many Markdown notes (single-file or batch mode) through Pica's
    /// lossless CST and bundled Pandoc/Typst runtime.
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
    /// Remove empty folders and stale orphaned `.pica-meta/` / `.pica-comments/` sidecar records inside a workspace.
    Clean(CleanArgs),
    /// Verify `G1`–`G6` / plugin strongly-connected state graphs, export Mermaid diagrams, and inspect live traces.
    #[cfg(feature = "dev-tools")]
    StateGraph(StateGraphArgs),
}

/// Arguments for an explicit GitHub release check.
#[derive(Debug, Args)]
pub struct UpdateArgs {
    /// Save a newer package in an existing directory. Never install it or overwrite files.
    #[arg(long, value_name = "DIR")]
    pub download: Option<PathBuf>,
    /// Print a machine-readable result.
    #[arg(long)]
    pub json: bool,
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

/// How findings and results are printed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub enum OutputFormat {
    /// One finding per line.
    #[default]
    Text,
    /// One JSON document.
    Json,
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
    /// Caller identity recorded in edit attribution and Agent Review history
    /// (auto-detected from environment fingerprints when omitted).
    #[arg(long, global = true, value_name = "NAME")]
    pub client: Option<String>,
    /// Emit machine-readable JSON output.
    #[arg(long, global = true)]
    pub json: bool,
    /// Override the Unix IPC socket directory (defaults to the current user's desktop socket).
    #[arg(long, global = true, value_name = "DIR", hide = true)]
    pub ipc_dir: Option<PathBuf>,
}

impl ControlConnArgs {
    /// Resolves the caller display name: explicit `--client` wins, then
    /// environment fingerprints (`CLAUDECODE`, `CODEX_SANDBOX`, `CURSOR_TRACE_ID`,
    /// `GEMINI_CLI`, `OPENCODE`, `AIDER_MODEL`), falling back to `"pica-cli"`.
    #[must_use]
    pub fn effective_client(&self) -> String {
        pica_mcp::resolve_client_identity(self.client.as_deref(), "pica-cli")
    }
}

/// Parses a whole number of at least 1.
pub(super) fn positive(raw: &str) -> Result<usize, String> {
    match raw.parse::<usize>() {
        Ok(0) => Err("must be at least 1".to_owned()),
        Ok(value) => Ok(value),
        Err(error) => Err(error.to_string()),
    }
}
