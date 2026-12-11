//! W3C `TextQuoteSelector` sidecar comment thread CLI grammar (`pica comment`).

use std::path::PathBuf;

use clap::{Args, Subcommand, ValueEnum};

/// Filter for comment thread resolution status in `pica comment list`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub enum CommentStatusFilter {
    /// Only open (unresolved) comment threads.
    Open,
    /// Only resolved comment threads.
    Resolved,
    /// Both open and resolved comment threads.
    #[default]
    All,
}

impl CommentStatusFilter {
    /// Machine-readable string representation used in JSON output.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Resolved => "resolved",
            Self::All => "all",
        }
    }
}

/// Arguments of `pica comment`.
#[derive(Debug, Args)]
pub struct CommentArgs {
    /// Folder workspace root (required when `<DOC>` is an absolute path; defaults to `.` for workspace-relative paths).
    #[arg(long, global = true, value_name = "DIR")]
    pub workspace: Option<PathBuf>,
    /// Emit machine-readable JSON output.
    #[arg(long, global = true)]
    pub json: bool,
    /// Override the sidecar device identifier under `.pica-comments/<device-id>/`.
    #[arg(long, global = true, value_name = "ID")]
    pub device_id: Option<String>,
    /// Comment action to run.
    #[command(subcommand)]
    pub action: CommentAction,
}

/// Subcommands under `pica comment`.
#[derive(Debug, Subcommand)]
pub enum CommentAction {
    /// List comment threads for a Markdown document with live relocated anchors.
    List(CommentListArgs),
    /// Add a W3C `TextQuoteSelector` comment thread to `.pica-comments/` without mutating the `.md` file.
    Add(CommentAddArgs),
    /// Append a reply to an existing comment thread.
    Reply(CommentReplyArgs),
    /// Mark a comment thread as resolved.
    Resolve(CommentThreadArgs),
    /// Reopen a resolved comment thread.
    Reopen(CommentThreadArgs),
    /// Delete (tombstone) a comment thread across devices.
    Delete(CommentThreadArgs),
}

/// Arguments of `pica comment list`.
#[derive(Debug, Args)]
pub struct CommentListArgs {
    /// Markdown document path inside the workspace.
    #[arg(value_name = "DOC")]
    pub doc: PathBuf,
    /// Filter threads by resolution status (`open`, `resolved`, or `all`).
    #[arg(long, value_enum, default_value_t = CommentStatusFilter::All)]
    pub status: CommentStatusFilter,
}

/// Arguments of `pica comment add`.
#[derive(Debug, Args)]
pub struct CommentAddArgs {
    /// Markdown document path inside the workspace.
    #[arg(value_name = "DOC")]
    pub doc: PathBuf,
    /// Exact quoted text inside the document to anchor this thread to.
    #[arg(long, value_name = "QUOTE")]
    pub exact: String,
    /// Optional surrounding text immediately before `--exact` (auto-extracted up to 32 chars if omitted when quote matches).
    #[arg(long, value_name = "STR")]
    pub prefix: Option<String>,
    /// Optional surrounding text immediately after `--exact` (auto-extracted up to 32 chars if omitted when quote matches).
    #[arg(long, value_name = "STR")]
    pub suffix: Option<String>,
    /// Optional structural CST block path hint (e.g. `heading:Intro/p[0]`).
    #[arg(long, value_name = "PATH")]
    pub block_path: Option<String>,
    /// Opening comment body text.
    #[arg(long, value_name = "TEXT")]
    pub body: String,
    /// Human or agent author display name (defaults to resolved agent or local user).
    #[arg(long, value_name = "NAME")]
    pub author: Option<String>,
    /// AI agent identifier recorded for attribution (auto-detected from environment fingerprints when omitted).
    #[arg(long, value_name = "AGENT")]
    pub client: Option<String>,
    /// Preview the selector, live anchor, and target sidecar file without writing to disk.
    #[arg(long)]
    pub dry_run: bool,
}

/// Arguments of `pica comment reply`.
#[derive(Debug, Args)]
pub struct CommentReplyArgs {
    /// Markdown document path inside the workspace.
    #[arg(value_name = "DOC")]
    pub doc: PathBuf,
    /// Target comment thread ID (from `pica comment list`).
    #[arg(long, value_name = "ID")]
    pub thread: String,
    /// Reply body text.
    #[arg(long, value_name = "TEXT")]
    pub body: String,
    /// Human or agent author display name (defaults to resolved agent or local user).
    #[arg(long, value_name = "NAME")]
    pub author: Option<String>,
    /// AI agent identifier recorded for attribution (auto-detected from environment fingerprints when omitted).
    #[arg(long, value_name = "AGENT")]
    pub client: Option<String>,
    /// Preview the reply without writing to disk.
    #[arg(long)]
    pub dry_run: bool,
}

/// Shared arguments for `pica comment resolve`, `reopen`, and `delete`.
#[derive(Debug, Args)]
pub struct CommentThreadArgs {
    /// Markdown document path inside the workspace.
    #[arg(value_name = "DOC")]
    pub doc: PathBuf,
    /// Target comment thread ID (from `pica comment list`).
    #[arg(long, value_name = "ID")]
    pub thread: String,
    /// Preview the mutation without writing to disk.
    #[arg(long)]
    pub dry_run: bool,
}
