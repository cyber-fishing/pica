//! Data model for content-addressed backup repositories, snapshots, 3-way
//! sync plans, and operation reports.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{SyncError, SyncResult};

/// Workspace-level non-secret backup configuration filename.
pub const CONFIG_FILE_NAME: &str = ".pica-sync.toml";
/// Default number of historical snapshots retained by garbage collection.
pub const DEFAULT_KEEP_SNAPSHOTS: usize = 30;
/// Default interval in minutes between scheduled background backups (1 hour).
pub const DEFAULT_AUTO_BACKUP_INTERVAL_MINS: u32 = 60;

/// Storage backend configuration stored in `.pica-sync.toml` (never holds secrets).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BackendConfig {
    /// Local filesystem, external SSD, or mounted NAS folder.
    LocalDir {
        /// Target backup repository directory path.
        path: PathBuf,
    },
    /// Any S3-compatible object storage (Cloudflare R2, Aliyun OSS, Tencent COS, MinIO, AWS S3).
    S3 {
        /// HTTPS (or loopback HTTP in tests) endpoint URL, e.g. `https://<acct>.r2.cloudflarestorage.com`.
        endpoint: String,
        /// Region name, e.g. `auto` (R2), `cn-hangzhou` (OSS), `us-east-1`.
        region: String,
        /// Target bucket name.
        bucket: String,
        /// Optional key prefix inside the bucket, e.g. `pica-notes`.
        #[serde(default)]
        prefix: String,
        /// Non-secret Access Key ID (Secret Access Key lives in OS Keychain).
        access_key_id: String,
        /// Use path-style URLs (`endpoint/bucket/key`, recommended for R2 & MinIO).
        #[serde(default = "default_true")]
        path_style: bool,
    },
    /// WebDAV server (Jianguoyun, Synology NAS, Nextcloud, Alist).
    WebDav {
        /// Server base URL, e.g. `https://dav.jianguoyun.com/dav/`.
        base_url: String,
        /// Account username (password/app token lives in OS Keychain).
        username: String,
        /// Remote folder path under `base_url`, e.g. `PicaBackup`.
        #[serde(default = "default_webdav_root")]
        root_path: String,
    },
}

const fn default_true() -> bool {
    true
}

fn default_webdav_root() -> String {
    "PicaBackup".to_owned()
}

impl BackendConfig {
    /// Short human-readable backend kind tag (`local`, `s3`, `webdav`).
    #[must_use]
    pub const fn kind_id(&self) -> &'static str {
        match self {
            Self::LocalDir { .. } => "local",
            Self::S3 { .. } => "s3",
            Self::WebDav { .. } => "webdav",
        }
    }

    /// Safe non-secret summary string for UI display.
    #[must_use]
    pub fn display_target(&self) -> String {
        match self {
            Self::LocalDir { path } => path.display().to_string(),
            Self::S3 {
                bucket,
                prefix,
                endpoint,
                ..
            } => {
                let host = endpoint
                    .trim_start_matches("https://")
                    .trim_start_matches("http://")
                    .trim_end_matches('/');
                if prefix.trim().is_empty() {
                    format!("{bucket} ({host})")
                } else {
                    format!("{bucket}/{} ({host})", prefix.trim_matches('/'))
                }
            }
            Self::WebDav {
                base_url,
                root_path,
                ..
            } => {
                let host = base_url
                    .trim_start_matches("https://")
                    .trim_start_matches("http://")
                    .trim_end_matches('/');
                format!("{host}/{}", root_path.trim_matches('/'))
            }
        }
    }
}

/// Workspace-scoped backup & sync configuration saved in `<workspace>/.pica-sync.toml`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncRepoConfig {
    /// Schema version (currently `1`).
    #[serde(default = "default_version")]
    pub version: u32,
    /// Stable repository identifier used to key secrets in the OS Keychain.
    pub repo_id: String,
    /// Storage backend target.
    pub backend: BackendConfig,
    /// Whether client-side ChaCha20-Poly1305 end-to-end encryption is enabled.
    #[serde(default)]
    pub encrypted: bool,
    /// Whether scheduled background backups run automatically at [`Self::auto_backup_interval_mins`].
    #[serde(default)]
    pub auto_backup_on_save: bool,
    /// Minimum interval in minutes between scheduled background backups (default: 60).
    #[serde(default = "default_auto_backup_interval_mins")]
    pub auto_backup_interval_mins: u32,
    /// Number of historical snapshots retained during garbage collection.
    #[serde(default = "default_keep_snapshots")]
    pub keep_snapshots: usize,
    /// Additional glob/prefix patterns excluded from backups.
    #[serde(default)]
    pub exclude: Vec<String>,
}

const fn default_version() -> u32 {
    1
}

const fn default_keep_snapshots() -> usize {
    DEFAULT_KEEP_SNAPSHOTS
}

const fn default_auto_backup_interval_mins() -> u32 {
    DEFAULT_AUTO_BACKUP_INTERVAL_MINS
}

impl SyncRepoConfig {
    /// Creates a new configuration with a fresh deterministic-safe repo identifier.
    #[must_use]
    pub fn new(repo_id: String, backend: BackendConfig, encrypted: bool) -> Self {
        Self {
            version: 1,
            repo_id,
            backend,
            encrypted,
            auto_backup_on_save: false,
            auto_backup_interval_mins: DEFAULT_AUTO_BACKUP_INTERVAL_MINS,
            keep_snapshots: DEFAULT_KEEP_SNAPSHOTS,
            exclude: Vec::new(),
        }
    }

    /// Builds the default zero-setup local backup configuration for `workspace_root`:
    /// fast unencrypted content-addressed snapshots stored under the platform
    /// Documents folder (`~/Documents/Pica Backups/<workspace>`), manual by default
    /// with 1-hour interval ready when scheduled backup is enabled.
    #[must_use]
    pub fn default_local_for_workspace(workspace_root: &Path) -> Self {
        let target = default_local_backup_dir(workspace_root);
        Self::default_local_at(workspace_root, target)
    }

    /// Builds the default unencrypted local backup configuration anchored under
    /// an explicit `backup_root` directory (useful for isolated headless tests).
    #[must_use]
    pub fn default_local_for_workspace_in(workspace_root: &Path, backup_root: &Path) -> Self {
        let slug = workspace_backup_slug(workspace_root);
        Self::default_local_at(workspace_root, backup_root.join(slug))
    }

    fn default_local_at(workspace_root: &Path, target: PathBuf) -> Self {
        let canonical =
            std::fs::canonicalize(workspace_root).unwrap_or_else(|_| workspace_root.to_path_buf());
        let seed = format!("local:{}:{}", canonical.display(), target.display());
        let repo_id = format!("pica-{}", &crate::crypto::sha256_hex(seed.as_bytes())[..12]);
        Self::new(repo_id, BackendConfig::LocalDir { path: target }, false)
    }

    /// Loads `<workspace>/.pica-sync.toml`, returning `Ok(None)` when unconfigured.
    pub fn load_from_workspace(workspace_root: &Path) -> SyncResult<Option<Self>> {
        let path = workspace_root.join(CONFIG_FILE_NAME);
        match std::fs::read_to_string(&path) {
            Ok(raw) => {
                let cfg: Self = toml::from_str(&raw)
                    .map_err(|e| SyncError::InvalidConfig(format!("{CONFIG_FILE_NAME}: {e}")))?;
                Ok(Some(cfg))
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(SyncError::io(path, err)),
        }
    }

    /// Atomically writes `<workspace>/.pica-sync.toml`.
    pub fn save_to_workspace(&self, workspace_root: &Path) -> SyncResult<()> {
        let path = workspace_root.join(CONFIG_FILE_NAME);
        let rendered = toml::to_string_pretty(self)
            .map_err(|e| SyncError::Format(format!("serialize {CONFIG_FILE_NAME}: {e}")))?;
        let tmp = workspace_root.join(".pica-sync.toml.tmp");
        std::fs::write(&tmp, rendered).map_err(|e| SyncError::io(&tmp, e))?;
        std::fs::rename(&tmp, &path).map_err(|e| SyncError::io(&path, e))?;
        Ok(())
    }
}

/// Resolves the default local backup folder for `workspace_root`:
/// - Respects `PICA_BACKUP_DIR` when set.
/// - Otherwise uses `<Documents>/Pica Backups/<workspace-name>` (e.g.
///   `~/Documents/Pica Backups/notes` on macOS/Linux, `%USERPROFILE%\Documents\Pica Backups\notes`
///   on Windows).
/// - Guarantees the backup directory never nests inside `workspace_root`.
#[must_use]
pub fn default_local_backup_dir(workspace_root: &Path) -> PathBuf {
    let slug = workspace_backup_slug(workspace_root);
    let base = if let Some(override_dir) = std::env::var_os("PICA_BACKUP_DIR")
        && !override_dir.is_empty()
    {
        PathBuf::from(override_dir)
    } else {
        user_documents_dir().join("Pica Backups")
    };
    let candidate = base.join(&slug);
    let canon_ws =
        std::fs::canonicalize(workspace_root).unwrap_or_else(|_| workspace_root.to_path_buf());
    if candidate.starts_with(&canon_ws) || candidate.starts_with(workspace_root) {
        return fallback_outside_workspace(&canon_ws, &slug);
    }
    candidate
}

fn user_documents_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    if let Some(profile) = std::env::var_os("USERPROFILE")
        && !profile.is_empty()
    {
        return PathBuf::from(profile).join("Documents");
    }
    #[cfg(target_os = "macos")]
    if let Some(home) = std::env::var_os("HOME")
        && !home.is_empty()
    {
        return PathBuf::from(home).join("Documents");
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_DOCUMENTS_DIR")
            && !xdg.is_empty()
        {
            return PathBuf::from(xdg);
        }
        if let Some(home) = std::env::var_os("HOME")
            && !home.is_empty()
        {
            return PathBuf::from(home).join("Documents");
        }
    }
    std::env::temp_dir().join("pica-documents")
}

fn fallback_outside_workspace(canon_ws: &Path, slug: &str) -> PathBuf {
    #[cfg(target_os = "macos")]
    if let Some(home) = std::env::var_os("HOME")
        && !home.is_empty()
    {
        let app_sup = PathBuf::from(home)
            .join("Library")
            .join("Application Support")
            .join("pica")
            .join("backups")
            .join(slug);
        if !app_sup.starts_with(canon_ws) {
            return app_sup;
        }
    }
    if let Some(parent) = canon_ws.parent() {
        let sibling = parent.join("Pica Backups").join(slug);
        if !sibling.starts_with(canon_ws) {
            return sibling;
        }
    }
    std::env::temp_dir().join("Pica Backups").join(slug)
}

fn workspace_backup_slug(workspace_root: &Path) -> String {
    let raw = workspace_root
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("workspace");
    let sanitized: String = raw
        .chars()
        .map(|c| {
            if c == '/' || c == '\\' || c == ':' || c.is_control() {
                '-'
            } else {
                c
            }
        })
        .collect();
    let trimmed = sanitized.trim().trim_matches('.');
    if trimmed.is_empty() {
        "workspace".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Top-level metadata stored at `repo.json` inside the remote backup repository.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoHeader {
    /// Repository format version (`1`).
    pub version: u32,
    /// Unique repository ID matching `SyncRepoConfig::repo_id`.
    pub repo_id: String,
    /// Whether blobs and snapshot manifests are encrypted with `PICAENC1`.
    pub encrypted: bool,
    /// Hex-encoded 16-byte PBKDF2 salt when `encrypted` is true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kdf_salt_hex: Option<String>,
    /// Unix creation timestamp (seconds).
    pub created_at_secs: u64,
}

/// Semantic file category recorded in each snapshot entry for fast UI breakdown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    /// Markdown note (`.md`, `.markdown`).
    Markdown,
    /// Image asset (`.png`, `.jpg`, `.webp`, `.svg`, etc.).
    Image,
    /// Video asset (`.mp4`, `.mov`, `.webm`, etc.).
    Video,
    /// Audio asset (`.mp3`, `.wav`, `.flac`, etc.).
    Audio,
    /// PDF document (`.pdf`).
    Pdf,
    /// Any other workspace file.
    Other,
}

impl EntryKind {
    /// Classifies a relative path by its file extension.
    #[must_use]
    pub fn from_path(rel_path: &str) -> Self {
        let ext = Path::new(rel_path)
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase);
        match ext.as_deref() {
            Some("md" | "markdown") => Self::Markdown,
            Some(
                "png" | "jpg" | "jpeg" | "webp" | "gif" | "svg" | "avif" | "bmp" | "ico" | "heic"
                | "tif" | "tiff",
            ) => Self::Image,
            Some("mp4" | "mov" | "webm" | "mkv" | "avi" | "m4v" | "flv" | "wmv") => Self::Video,
            Some("mp3" | "wav" | "flac" | "m4a" | "ogg" | "aac" | "opus") => Self::Audio,
            Some("pdf") => Self::Pdf,
            _ => Self::Other,
        }
    }
}

/// One workspace file recorded in a content-addressed snapshot manifest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotEntry {
    /// Normalized forward-slash relative path inside the workspace.
    pub path: String,
    /// Lowercase hex SHA-256 of the raw plaintext file contents.
    pub sha256: String,
    /// Plaintext file size in bytes.
    pub bytes: u64,
    /// Last modification timestamp (Unix seconds).
    pub modified_secs: u64,
    /// Semantic file kind for UI summaries.
    pub kind: EntryKind,
}

/// One point-in-time snapshot of an entire Pica workspace (`snapshots/<id>.json`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotManifest {
    /// Lexicographically sortable snapshot ID (`YYYYMMDDTHHMMSSmmmZ-<short_hash>`).
    pub id: String,
    /// Unix creation timestamp (seconds).
    pub created_at_secs: u64,
    /// Unix creation timestamp (milliseconds, used for exact ordering within one second).
    #[serde(default)]
    pub created_at_ms: u64,
    /// Device hostname or label that created this snapshot.
    pub device: String,
    /// Optional human-readable note (e.g. `"Auto backup"` or user message).
    pub note: String,
    /// Immediate parent snapshot ID, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    /// All tracked files sorted by `path`.
    pub entries: Vec<SnapshotEntry>,
    /// Sum of plaintext byte sizes across `entries`.
    pub total_bytes: u64,
    /// Count of distinct content blobs referenced by `entries`.
    pub unique_blobs: usize,
}

impl SnapshotManifest {
    /// Returns the number of Markdown files in this snapshot.
    #[must_use]
    pub fn markdown_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| e.kind == EntryKind::Markdown)
            .count()
    }

    /// Returns the number of media files (Image + Video + Audio + PDF) in this snapshot.
    #[must_use]
    pub fn media_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| {
                matches!(
                    e.kind,
                    EntryKind::Image | EntryKind::Video | EntryKind::Audio | EntryKind::Pdf
                )
            })
            .count()
    }
}

/// How bidirectional [`crate::SyncEngine::sync`] handles files modified on both
/// the local device and a remote device since the last synced snapshot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ConflictPolicy {
    /// Never lose data: keep local version in place AND write remote version to
    /// `<stem>.sync-conflict-<YYYYMMDD-HHMMSS>.<ext>` alongside it.
    #[default]
    KeepBoth,
    /// Local version wins and overwrites the remote copy in the new snapshot.
    KeepLocal,
    /// Remote version wins and replaces the local file on disk.
    TakeRemote,
}

/// One file changed on both sides since the common baseline snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncConflict {
    /// Workspace-relative file path.
    pub path: String,
    /// Local file entry.
    pub local: SnapshotEntry,
    /// Remote file entry.
    pub remote: SnapshotEntry,
}

/// 3-way comparison between local files, last synced baseline, and latest remote snapshot.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncPlan {
    /// Last snapshot ID synced on this machine, if any.
    pub baseline_snapshot_id: Option<String>,
    /// Latest snapshot ID present in the remote repository, if any.
    pub remote_snapshot_id: Option<String>,
    /// Files added locally since baseline.
    pub local_added: Vec<SnapshotEntry>,
    /// Files modified locally since baseline.
    pub local_modified: Vec<SnapshotEntry>,
    /// Files deleted locally since baseline.
    pub local_deleted: Vec<String>,
    /// Files added remotely since baseline.
    pub remote_added: Vec<SnapshotEntry>,
    /// Files modified remotely since baseline.
    pub remote_modified: Vec<SnapshotEntry>,
    /// Files deleted remotely since baseline.
    pub remote_deleted: Vec<String>,
    /// Files modified differently on both sides.
    pub conflicts: Vec<SyncConflict>,
}

impl SyncPlan {
    /// True when local workspace and latest remote snapshot are already identical.
    #[must_use]
    pub fn is_up_to_date(&self) -> bool {
        self.local_added.is_empty()
            && self.local_modified.is_empty()
            && self.local_deleted.is_empty()
            && self.remote_added.is_empty()
            && self.remote_modified.is_empty()
            && self.remote_deleted.is_empty()
            && self.conflicts.is_empty()
    }

    /// Count of local pending changes (added + modified + deleted).
    #[must_use]
    pub fn local_change_count(&self) -> usize {
        self.local_added.len() + self.local_modified.len() + self.local_deleted.len()
    }

    /// Count of remote pending changes (added + modified + deleted).
    #[must_use]
    pub fn remote_change_count(&self) -> usize {
        self.remote_added.len() + self.remote_modified.len() + self.remote_deleted.len()
    }
}

/// Progress update emitted during backup, sync, restore, or GC.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncProgress {
    /// Completed work items in the current phase.
    pub completed: usize,
    /// Total work items in the current phase.
    pub total: usize,
    /// Short phase description (e.g. `"Uploading blobs"`).
    pub phase: String,
}

/// Summary returned after an incremental content-addressed backup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackupReport {
    /// Newly created snapshot ID (or existing snapshot ID when unchanged).
    pub snapshot_id: String,
    /// True when the workspace matched the latest snapshot so no new snapshot was needed.
    pub unchanged: bool,
    /// Total files tracked in the snapshot.
    pub total_files: usize,
    /// Distinct blobs newly uploaded in this backup.
    pub uploaded_blobs: usize,
    /// Distinct blobs skipped because they already existed in the repository.
    pub deduped_blobs: usize,
    /// Total plaintext bytes newly uploaded.
    pub uploaded_bytes: u64,
    /// Total plaintext bytes saved via content-addressed deduplication.
    pub deduped_bytes: u64,
}

/// Summary returned after a 3-way bidirectional sync.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncReport {
    /// Resulting snapshot ID after sync (if any changes occurred or baseline updated).
    pub snapshot_id: Option<String>,
    /// Number of remote files downloaded to the local workspace.
    pub downloaded_files: usize,
    /// Number of local files deleted because they were deleted remotely.
    pub deleted_local_files: usize,
    /// Number of new content blobs uploaded to the remote repository.
    pub uploaded_blobs: usize,
    /// Number of bytes newly uploaded.
    pub uploaded_bytes: u64,
    /// Number of bytes saved by blob deduplication.
    pub deduped_bytes: u64,
    /// Conflict copy paths written locally under [`ConflictPolicy::KeepBoth`].
    pub conflict_copies: Vec<String>,
}

/// Summary returned after restoring one file or a full snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestoreReport {
    /// Snapshot ID restored from.
    pub snapshot_id: String,
    /// Number of files written to disk.
    pub restored_files: usize,
    /// Total plaintext bytes written.
    pub restored_bytes: u64,
}

/// Summary returned after pruning old snapshots and unreferenced blobs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GcReport {
    /// Snapshots pruned beyond retention limit.
    pub pruned_snapshots: usize,
    /// Snapshots kept.
    pub kept_snapshots: usize,
    /// Unreferenced blobs deleted from storage.
    pub deleted_blobs: usize,
    /// Estimated bytes reclaimed.
    pub reclaimed_bytes: u64,
}

/// Dry-run plan for an incremental content-addressed backup (zero mutation).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BackupPlan {
    /// Latest existing snapshot ID in the repository, if any.
    pub latest_snapshot_id: Option<String>,
    /// True when the workspace already matches the latest snapshot.
    pub unchanged: bool,
    /// True when executing backup would publish a new snapshot.
    pub would_create_snapshot: bool,
    /// Total tracked workspace files.
    pub total_files: usize,
    /// Distinct content blobs that would be uploaded.
    pub blobs_to_upload: usize,
    /// Distinct content blobs already present in the repository.
    pub deduped_blobs: usize,
    /// Total plaintext bytes that would be uploaded.
    pub bytes_to_upload: u64,
    /// Total plaintext bytes saved via content-addressed deduplication.
    pub deduped_bytes: u64,
    /// Workspace-relative file paths whose blobs would be newly uploaded.
    pub files_to_upload: Vec<String>,
}

/// How restoring one file from a snapshot would affect the workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RestoreFileAction {
    /// Target file does not currently exist on disk and would be created.
    Create,
    /// Target file exists on disk with different content and would be overwritten.
    Overwrite,
    /// Target file already exists on disk with identical SHA-256 content.
    Unchanged,
}

/// One file entry in a dry-run snapshot restore plan.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RestoreFilePlan {
    /// Workspace-relative file path.
    pub path: String,
    /// Plaintext byte size of the snapshot entry.
    pub bytes: u64,
    /// Whether restoring this file creates, overwrites, or matches disk.
    pub action: RestoreFileAction,
}

/// Dry-run plan for restoring one file or an entire snapshot (zero mutation).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RestorePlan {
    /// Snapshot ID to restore from.
    pub snapshot_id: String,
    /// Total files selected for restore.
    pub total_files: usize,
    /// Total plaintext bytes across selected files.
    pub total_bytes: u64,
    /// Workspace-relative paths that would be newly created on disk.
    pub files_to_create: Vec<String>,
    /// Workspace-relative paths that already exist with differing content and would be overwritten.
    pub files_to_overwrite: Vec<String>,
    /// Workspace-relative paths already matching the snapshot content on disk.
    pub unchanged_files: Vec<String>,
    /// Detailed per-file restore actions sorted by path.
    pub files: Vec<RestoreFilePlan>,
}

/// Dry-run plan for snapshot pruning and orphan blob garbage collection (zero mutation).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct GcPlan {
    /// Snapshot retention count evaluated (`keep_last.max(1)`).
    pub keep_snapshots: usize,
    /// Number of snapshots that would be pruned.
    pub pruned_snapshots: usize,
    /// Snapshot IDs that would be pruned.
    pub pruned_snapshot_ids: Vec<String>,
    /// Number of snapshots that would be retained (including active peer baselines).
    pub kept_snapshots: usize,
    /// Number of unreferenced blobs that would be deleted.
    pub reclaimable_blobs: usize,
    /// Total stored bytes that would be reclaimed.
    pub reclaimable_bytes: u64,
}
