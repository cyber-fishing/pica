//! Control-plane, daemon, watcher, desktop UI, proposal, and escape-hatch CLI grammar.

use std::path::PathBuf;

use clap::{Args, Subcommand, ValueEnum};

use super::ControlConnArgs;

/// Shared `--json` and hidden `--ipc-dir` flags for single-level IPC commands.
#[derive(Clone, Debug, Args)]
pub struct IpcOutputArgs {
    /// Emit machine-readable JSON output.
    #[arg(long)]
    pub json: bool,
    /// Override the Unix IPC socket directory.
    #[arg(long, value_name = "DIR", hide = true)]
    pub ipc_dir: Option<PathBuf>,
}

/// Arguments of `pica status`.
#[derive(Debug, Args)]
pub struct StatusArgs {
    /// Workspace directory to report if desktop is offline (default: current directory).
    #[arg(long, value_name = "DIR", default_value = ".")]
    pub workspace: PathBuf,
    /// Shared JSON output and IPC directory flags.
    #[command(flatten)]
    pub ipc: IpcOutputArgs,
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
    /// Exit cleanly after emitting the first event.
    #[arg(long)]
    pub once: bool,
    /// Optional maximum duration to watch in seconds before exiting cleanly.
    #[arg(long, value_name = "SECONDS")]
    pub timeout: Option<u64>,
    /// Poll interval in milliseconds (default: 100).
    #[arg(long, value_name = "MS", default_value_t = 100)]
    pub interval_ms: u64,
    /// Shared NDJSON output and IPC directory flags.
    #[command(flatten)]
    pub ipc: IpcOutputArgs,
}

/// Arguments of `pica open`.
#[derive(Debug, Args)]
pub struct OpenArgs {
    /// File or workspace folder to open, with optional `#3~k7f2`, `#heading-slug`, or `#L42` anchor.
    #[arg(value_name = "PATH[#REF]")]
    pub target: String,
    /// Activate and focus Pica desktop window (default: open without stealing terminal focus).
    #[arg(long)]
    pub focus: bool,
    /// Open in background without raising the desktop window.
    #[arg(long, conflicts_with = "focus")]
    pub bg: bool,
    /// Print the resolved open request without contacting or launching Pica desktop.
    #[arg(long)]
    pub dry_run: bool,
    /// Shared JSON output and IPC directory flags.
    #[command(flatten)]
    pub ipc: IpcOutputArgs,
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

/// Human-Agent relay mode for `pica ui spotlight` / `pica ui act`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum CoPilotModeArg {
    /// Highlight the control and wait for the human user to click it.
    Guide,
    /// Highlight and execute the UI action smoothly (`Esc` cancels).
    Step,
    /// Highlight and wait for explicit human confirmation before running.
    Confirm,
}

impl CoPilotModeArg {
    /// Wire value for `ui_spotlight` / `ui_act`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Guide => "guide",
            Self::Step => "step",
            Self::Confirm => "confirm",
        }
    }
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
    /// Enumerate live semantic UI targets from the canonical UI mirror (`#598 M3`).
    Targets {
        /// Optional surface region filter (e.g. `titlebar`, `activity_bar`, `status_bar`).
        #[arg(long, value_name = "REGION")]
        region: Option<String>,
    },
    /// Visually highlight a mirrored UI control with a Co-Pilot spotlight callout.
    Spotlight {
        /// Target `action_id` or element key from `pica ui targets`.
        #[arg(value_name = "TARGET", required_unless_present = "clear")]
        target: Option<String>,
        /// Optional step explanation displayed inside the spotlight callout.
        #[arg(long, value_name = "TEXT")]
        message: Option<String>,
        /// Handoff mode (`guide`, `step`, or `confirm`).
        #[arg(long, value_enum, default_value = "guide")]
        mode: CoPilotModeArg,
        /// Optional auto-dismiss duration in milliseconds.
        #[arg(long, value_name = "MS")]
        duration_ms: Option<u64>,
        /// Dismiss any active spotlight overlay immediately.
        #[arg(long)]
        clear: bool,
    },
    /// Trigger or visually guide a mirrored UI control (`guide` / `step` / `confirm`).
    Act {
        /// Target `action_id` or element key from `pica ui targets`.
        #[arg(value_name = "TARGET")]
        target: String,
        /// Show the Co-Pilot visual spotlight callout while acting.
        #[arg(long)]
        visual: bool,
        /// Handoff mode (`guide`, `step`, or `confirm`).
        #[arg(long, value_enum, default_value = "step")]
        mode: CoPilotModeArg,
        /// Optional step explanation displayed inside the visual callout.
        #[arg(long, value_name = "TEXT")]
        message: Option<String>,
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
    /// Enforce atomic all-or-nothing execution (for `pica_batch` and write commands).
    #[arg(long)]
    pub atomic: bool,
    /// Shared connection and output flags.
    #[command(flatten)]
    pub conn: ControlConnArgs,
}
