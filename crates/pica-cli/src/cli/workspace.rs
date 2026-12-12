//! Workspace maintenance, search, lint, format, media vault, and backup CLI grammar.

use std::path::PathBuf;

use clap::{Args, Subcommand, ValueEnum};

use super::{OutputFormat, positive};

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
