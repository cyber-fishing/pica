//! Workspace maintenance, search, lint, format, media vault, and backup CLI grammar.

use std::path::PathBuf;

use clap::{Args, Subcommand, ValueEnum};

use super::{ModeArg, OutputFormat, positive};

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
    /// Shorthand for `--format json`.
    #[arg(long)]
    pub json: bool,
    /// Check the running Pica desktop's live in-memory buffers (including pending unreviewed edits).
    #[arg(long, conflicts_with = "stdin")]
    pub live: bool,
    /// Read Markdown content from standard input instead of files on disk.
    #[arg(long, conflicts_with_all = ["live", "fix"])]
    pub stdin: bool,
    /// Scope diagnostics (and `--fix`) to a single CST block (`#<path>~<4char>`, e.g. `#3~k7f2`).
    #[arg(long, value_name = "REF")]
    pub block_ref: Option<String>,
    /// Filter findings to specific rule code(s) (repeatable or comma-separated, e.g. `--rule VMD001,VMD203`).
    #[arg(long = "rule", value_name = "CODE", value_delimiter = ',')]
    pub rules: Vec<String>,
    /// Filter findings by minimum severity (`error`, `warning`, or `info`).
    #[arg(long, value_name = "LEVEL")]
    pub severity: Option<String>,
    /// Apply safe preferred auto-fixes atomically (on disk or via live desktop).
    #[arg(long, conflicts_with = "fix_dry_run")]
    pub fix: bool,
    /// Preview safe preferred auto-fixes and diff hunks without modifying disk or live buffers.
    #[arg(long, conflicts_with = "fix")]
    pub fix_dry_run: bool,
    /// Caller identity for `--live --fix` attribution.
    #[arg(long, value_name = "NAME")]
    pub client: Option<String>,
    /// Write mode override for `--live --fix` (`read-only`, `inline-review`, `review-required`, `auto-apply`).
    #[arg(long, value_enum)]
    pub mode: Option<ModeArg>,
    /// Override the Unix IPC socket directory (for tests/isolated profiles).
    #[arg(long, value_name = "DIR", hide = true)]
    pub ipc_dir: Option<PathBuf>,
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
    /// Format live in-memory buffers inside the running Pica desktop.
    #[arg(long, conflicts_with = "stdin")]
    pub live: bool,
    /// Read Markdown from standard input and print formatted output to stdout.
    #[arg(long, conflicts_with_all = ["live", "write"])]
    pub stdin: bool,
    /// Format only one CST block (`#<path>~<4char>`, e.g. `#3~k7f2`) with zero unrelated diff.
    #[arg(long, value_name = "REF")]
    pub block_ref: Option<String>,
    /// Formatting level: `1` = strict structural equivalence (default), `2` = constructive safe repairs.
    #[arg(long, value_name = "1|2", default_value_t = 1)]
    pub level: u8,
    /// Enable optional CJK ↔ Latin / digit / inline-code automatic spacing.
    #[arg(long)]
    pub cjk_spacing: bool,
    /// Caller identity for `--live` attribution.
    #[arg(long, value_name = "NAME")]
    pub client: Option<String>,
    /// Write mode override for `--live` formatting.
    #[arg(long, value_enum)]
    pub mode: Option<ModeArg>,
    /// Override the Unix IPC socket directory (for tests/isolated profiles).
    #[arg(long, value_name = "DIR", hide = true)]
    pub ipc_dir: Option<PathBuf>,
    /// Markdown paths inside the workspace. Required unless `--stdin` is passed.
    #[arg(value_name = "PATH")]
    pub paths: Vec<PathBuf>,
}

/// Arguments of `pica verify`.
#[derive(Debug, Args)]
pub struct VerifyArgs {
    /// Workspace directory (default: current directory).
    #[arg(long, value_name = "DIR", default_value = ".")]
    pub workspace: PathBuf,
    /// Verify the running Pica desktop's live in-memory buffers.
    #[arg(long, conflicts_with_all = ["headless", "stdin"])]
    pub live: bool,
    /// Force disk-backed headless verification even if Pica desktop is running.
    #[arg(long, conflicts_with = "live")]
    pub headless: bool,
    /// Read Markdown content from standard input instead of workspace files.
    #[arg(long, conflicts_with = "live")]
    pub stdin: bool,
    /// Scope verification to a single CST block (`#<path>~<4char>`, e.g. `#3~k7f2`).
    #[arg(long, value_name = "REF")]
    pub block_ref: Option<String>,
    /// Formatting check level (`1` = strict, `2` = constructive; default `1`).
    #[arg(long, value_name = "1|2", default_value_t = 1)]
    pub format_level: u8,
    /// Skip formatting drift verification (still runs Markdown, LaTeX, Mermaid, local links, and custom syntax checks).
    #[arg(long)]
    pub no_format_check: bool,
    /// Emit machine-readable JSON output.
    #[arg(long)]
    pub json: bool,
    /// Caller identity for `--live` queries.
    #[arg(long, value_name = "NAME")]
    pub client: Option<String>,
    /// Override the Unix IPC socket directory (for tests/isolated profiles).
    #[arg(long, value_name = "DIR", hide = true)]
    pub ipc_dir: Option<PathBuf>,
    /// Optional workspace-relative Markdown paths (default: all workspace Markdown files).
    #[arg(value_name = "PATH")]
    pub paths: Vec<PathBuf>,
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
    /// Shorthand for `--format json`.
    #[arg(long, global = true)]
    pub json: bool,
    /// Preview planned changes without mutating local files, config, or remote storage.
    #[arg(long, global = true)]
    pub dry_run: bool,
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

/// Arguments of `pica backup init`.
#[derive(Debug, Args)]
pub struct BackupInitArgs {
    /// Storage backend type (`local`, `s3`, or `webdav`).
    #[arg(long)]
    pub backend: String,
    /// Target folder path (when `--backend local`).
    #[arg(long)]
    pub path: Option<PathBuf>,
    /// S3 endpoint URL (e.g. `https://<acct>.r2.cloudflarestorage.com`).
    #[arg(long)]
    pub endpoint: Option<String>,
    /// S3 region (e.g. `auto`, `cn-hangzhou`, `us-east-1`).
    #[arg(long, default_value = "auto")]
    pub region: String,
    /// S3 bucket name.
    #[arg(long)]
    pub bucket: Option<String>,
    /// Optional S3 key prefix inside bucket.
    #[arg(long, default_value = "")]
    pub prefix: String,
    /// S3 Access Key ID (Secret Access Key comes from `PICA_SYNC_SECRET_KEY` or OS Keychain).
    #[arg(long)]
    pub access_key: Option<String>,
    /// WebDAV server base URL (e.g. `https://dav.jianguoyun.com/dav/`).
    #[arg(long)]
    pub url: Option<String>,
    /// WebDAV username (password comes from `PICA_SYNC_WEBDAV_PASSWORD` or OS Keychain).
    #[arg(long)]
    pub username: Option<String>,
    /// WebDAV folder path under `--url`.
    #[arg(long, default_value = "PicaBackup")]
    pub root_path: String,
    /// Enable client-side ChaCha20-Poly1305 end-to-end encryption.
    #[arg(long)]
    pub encrypted: bool,
}

/// Subcommands under `pica backup`.
#[derive(Debug, Subcommand)]
pub enum BackupAction {
    /// Initialize `.pica-sync.toml` for Local, S3/R2/OSS, or WebDAV storage.
    Init(Box<BackupInitArgs>),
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
    /// Workspace root to clean empty directories and stale sidecars inside (default: current directory).
    #[arg(long, value_name = "DIR", default_value = ".")]
    pub workspace: PathBuf,
    /// Preview which empty folders and stale sidecar records would be removed without touching disk.
    #[arg(long)]
    pub dry_run: bool,
    /// Only clean stale `.pica-meta/` and `.pica-comments/` sidecar records for deleted notes (skip empty-folder pruning).
    #[arg(long)]
    pub sidecars: bool,
    /// Output format (`text` or `json`).
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
    /// Shorthand for `--format json`.
    #[arg(long)]
    pub json: bool,
}
