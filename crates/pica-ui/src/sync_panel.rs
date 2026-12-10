//! Embedded Content-Addressed Backup & Multi-Device Sync settings module (`pica-sync`).
//!
//! Defaults to fast, unencrypted, content-addressed local directory backups under
//! the platform Documents folder (`~/Documents/Pica Backups/<workspace>`), ready
//! for immediate one-click manual snapshots or optional hourly background backups,
//! with S3 / R2 / OSS / MinIO and WebDAV available as alternate targets.
//!
//! All storage I/O and SHA-256 hashing run off the UI thread via
//! [`rune::task::spawn`] and wake the window cleanly through [`rune::Waker`].
//! Remote credentials (S3 / WebDAV) live strictly in [`SyncCredentialStore`]
//! (OS Keychain in production, in-memory in isolated tests) and never touch
//! `.pica-sync.toml`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Local};
use pica_sync::{
    BackendConfig, BackupReport, CONFIG_FILE_NAME, ConflictPolicy,
    DEFAULT_AUTO_BACKUP_INTERVAL_MINS, GcReport, KeyringSyncCredentials, MemorySyncCredentials,
    RepoSecrets, RestoreReport, SecretSlot, SnapshotManifest, SyncCredentialStore, SyncEngine,
    SyncRepoConfig, SyncReport, open_backend, sha256_hex,
};
#[cfg(test)]
use rune::ScrollSpec;
use rune::task::spawn;
use rune::{
    Color, Cursor, El, FileDialogOptions, Icon, TextEdit, TextStyle, Tx, Waker, col, icon, row,
    text,
};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, ControlSize, TextInput};
use secrecy::SecretString;

use crate::i18n::{text as tr_text, tr};
use crate::theme::WorkbenchTheme;

/// Stable root key for headless tests and layout audits.
#[cfg(test)]
pub(crate) const SYNC_SIDEBAR_KEY: &str = "sync-sidebar";

static ICON_CLOUD_SYNC: Icon = Icon {
    name: "pica-sync-cloud",
    view: 16.0,
    body: r#"<path d="M4.2 12.2H11.6A2.6 2.6 0 0 0 11.9 7.05A3.9 3.9 0 0 0 4.4 6.1A2.9 2.9 0 0 0 4.2 12.2Z" stroke="currentColor" stroke-linejoin="round"/><path d="M6.4 9.6L8 8L9.6 9.6M8 8V11.2" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

static ICON_REFRESH: Icon = Icon {
    name: "pica-sync-refresh",
    view: 16.0,
    body: r#"<path d="M13 8A5 5 0 1 1 11.4 4.35M13 2.5V5.5H10" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

static ICON_SLIDERS: Icon = Icon {
    name: "pica-sync-sliders",
    view: 16.0,
    body: r#"<path d="M2.5 4.5H13.5M2.5 8H13.5M2.5 11.5H13.5" stroke="currentColor" stroke-linecap="round"/><circle cx="5.5" cy="4.5" r="1.4" fill="currentColor"/><circle cx="10.5" cy="8" r="1.4" fill="currentColor"/><circle cx="6.5" cy="11.5" r="1.4" fill="currentColor"/>"#,
};

/// Selected backend tab in the setup / edit form.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum BackendChoice {
    /// Local directory, external SSD, or mounted network volume (default).
    #[default]
    LocalDir,
    /// Any S3-compatible object storage (Cloudflare R2, Aliyun OSS, MinIO, AWS S3).
    S3,
    /// WebDAV server (Jianguoyun, NAS, Nextcloud).
    WebDav,
}

/// Active background operation in [`SyncPanelState`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SyncOpKind {
    Refresh,
    TestConnection,
    Backup,
    Sync,
    Restore,
    Gc,
}

/// Pending mutating operation waiting for the host to save open dirty documents first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PendingSyncOp {
    Backup,
    Sync,
    Restore(String),
}

/// Side-effect emitted by [`SyncPanelState`] for `workbench_host` to execute.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SyncHostAction {
    /// Save all dirty open documents, then call [`SyncPanelState::proceed`] or [`SyncPanelState::save_failed`].
    SaveAllThen(PendingSyncOp),
    /// Workspace files changed on disk (sync pull or snapshot restore); refresh panels & open buffers.
    ReconcileOpenDocs,
    /// Push a user-facing toast message.
    Toast { is_error: bool, message: String },
}

enum SyncWorkerResult {
    Loaded {
        config: Option<SyncRepoConfig>,
        snapshots: Vec<SnapshotManifest>,
        error: Option<String>,
    },
    Tested(Result<usize, String>),
    BackedUp(Result<(BackupReport, Vec<SnapshotManifest>), String>),
    AutoBackedUp(Option<(BackupReport, Vec<SnapshotManifest>)>),
    Synced(Result<(SyncReport, Vec<SnapshotManifest>), String>),
    Restored(Result<RestoreReport, String>),
    GarbageCollected(Result<(GcReport, Vec<SnapshotManifest>), String>),
}

/// Per-window state for the native Rune Backup & Sync settings card.
pub(crate) struct SyncPanelState {
    workspace_root: PathBuf,
    isolated: bool,
    credentials: Arc<dyn SyncCredentialStore>,
    waker: Option<Waker>,
    visible: bool,
    loaded_once: bool,
    config: Option<SyncRepoConfig>,
    snapshots: Vec<SnapshotManifest>,
    last_backup: Option<BackupReport>,
    last_sync: Option<SyncReport>,
    last_gc: Option<GcReport>,
    editing_config: bool,
    confirm_restore_id: Option<String>,

    // Target configuration form inputs.
    backend_choice: BackendChoice,
    s3_endpoint: TextEdit,
    s3_bucket: TextEdit,
    s3_region: TextEdit,
    s3_prefix: TextEdit,
    s3_access_key: TextEdit,
    s3_secret_key: TextEdit,
    s3_path_style: bool,
    webdav_url: TextEdit,
    webdav_user: TextEdit,
    webdav_password: TextEdit,
    local_path: TextEdit,
    auto_backup_enabled: bool,
    auto_backup_interval_mins: u32,
    last_auto_backup_at: Option<Instant>,

    // Worker plumbing & feedback.
    busy: Option<SyncOpKind>,
    rx: Option<mpsc::Receiver<SyncWorkerResult>>,
    notice: Option<(bool, String)>,
    pending_actions: Vec<SyncHostAction>,
}

impl SyncPanelState {
    /// Creates a new Backup & Sync panel for `workspace_root`.
    ///
    /// Defaults to fast unencrypted local backups under the platform Documents
    /// directory (`~/Documents/Pica Backups/<workspace>`). When `isolated` is
    /// true (headless tests), credentials stay strictly in memory and the
    /// default backup path stays beside the temporary workspace.
    #[must_use]
    pub(crate) fn new(workspace_root: &Path, isolated: bool) -> Self {
        let credentials: Arc<dyn SyncCredentialStore> = if isolated {
            Arc::new(MemorySyncCredentials::default())
        } else {
            Arc::new(KeyringSyncCredentials)
        };
        Self::with_credentials(workspace_root, isolated, credentials)
    }

    /// Creates a panel backed by an explicit [`SyncCredentialStore`].
    #[must_use]
    pub(crate) fn with_credentials(
        workspace_root: &Path,
        isolated: bool,
        credentials: Arc<dyn SyncCredentialStore>,
    ) -> Self {
        let default_cfg = default_local_config_for(workspace_root, isolated);
        let default_local_str = match &default_cfg.backend {
            BackendConfig::LocalDir { path } => path.to_string_lossy().into_owned(),
            _ => String::new(),
        };
        Self {
            workspace_root: workspace_root.to_path_buf(),
            isolated,
            credentials,
            waker: None,
            visible: false,
            loaded_once: false,
            config: Some(default_cfg),
            snapshots: Vec::new(),
            last_backup: None,
            last_sync: None,
            last_gc: None,
            editing_config: false,
            confirm_restore_id: None,
            backend_choice: BackendChoice::LocalDir,
            s3_endpoint: TextEdit::new(""),
            s3_bucket: TextEdit::new(""),
            s3_region: TextEdit::new("auto"),
            s3_prefix: TextEdit::new("pica-notes"),
            s3_access_key: TextEdit::new(""),
            s3_secret_key: TextEdit::new(""),
            s3_path_style: true,
            webdav_url: TextEdit::new(""),
            webdav_user: TextEdit::new(""),
            webdav_password: TextEdit::new(""),
            local_path: TextEdit::new(default_local_str),
            auto_backup_enabled: false,
            auto_backup_interval_mins: DEFAULT_AUTO_BACKUP_INTERVAL_MINS,
            last_auto_backup_at: None,
            busy: None,
            rx: None,
            notice: None,
            pending_actions: Vec::new(),
        }
    }

    /// Computes the default local Documents backup configuration for this workspace.
    fn default_local_config(&self) -> SyncRepoConfig {
        default_local_config_for(&self.workspace_root, self.isolated)
    }

    /// Installs the Rune [`Waker`] used by worker threads to wake the UI loop.
    pub(crate) fn install_waker(&mut self, waker: Waker) {
        self.waker = Some(waker);
    }

    /// Updates sidebar visibility; triggers a lazy background refresh on first open.
    pub(crate) fn set_visible(&mut self, visible: bool) {
        let newly_visible = visible && !self.visible;
        self.visible = visible;
        if newly_visible && !self.loaded_once && self.busy.is_none() {
            self.refresh();
        }
    }

    /// True while a background backup, sync, restore, test, or GC job is running.
    #[must_use]
    pub(crate) fn is_running(&self) -> bool {
        self.busy.is_some()
    }

    /// Returns the currently loaded repository configuration, if any.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn config(&self) -> Option<&SyncRepoConfig> {
        self.config.as_ref()
    }

    /// Returns cached remote snapshots (newest first).
    #[cfg(test)]
    #[must_use]
    pub(crate) fn snapshots(&self) -> &[SnapshotManifest] {
        &self.snapshots
    }

    /// Toggles automatic background backup and persists `.pica-sync.toml` if configured.
    pub(crate) fn set_auto_backup_enabled(&mut self, enabled: bool) {
        self.auto_backup_enabled = enabled;
        if let Some(cfg) = self.config.as_mut() {
            cfg.auto_backup_on_save = enabled;
            let _ = cfg.save_to_workspace(&self.workspace_root);
        }
    }

    /// Updates automatic backup interval (minutes) and persists `.pica-sync.toml` if configured.
    pub(crate) fn set_auto_backup_interval(&mut self, mins: u32) {
        let clamped = mins.clamp(5, 240);
        self.auto_backup_interval_mins = clamped;
        if let Some(cfg) = self.config.as_mut() {
            cfg.auto_backup_interval_mins = clamped;
            let _ = cfg.save_to_workspace(&self.workspace_root);
        }
    }

    /// Quiet periodic auto-backup scheduler invoked from `poll_all` when the
    /// official `backup_sync` plugin is enabled. Never blocks the UI thread and
    /// skips creating snapshots when nothing changed.
    pub(crate) fn tick_auto_backup(&mut self, now: Instant, allow_background: bool) {
        if !allow_background || self.busy.is_some() {
            return;
        }
        if !self.loaded_once {
            self.refresh();
            return;
        }
        let Some(cfg) = self.config.clone() else {
            return;
        };
        if !cfg.auto_backup_on_save {
            return;
        }
        let interval = Duration::from_secs(u64::from(cfg.auto_backup_interval_mins.max(5)) * 60);
        if let Some(last) = self.last_auto_backup_at
            && now.saturating_duration_since(last) < interval
        {
            return;
        }
        self.last_auto_backup_at = Some(now);
        let root = self.workspace_root.clone();
        let creds = Arc::clone(&self.credentials);
        let waker = self.waker.clone();
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        self.busy = Some(SyncOpKind::Backup);
        if spawn("pica-sync-auto-backup".to_owned(), move || {
            let outcome = run_quiet_auto_backup_blocking(&root, &cfg, creds.as_ref());
            let _ = tx.send(SyncWorkerResult::AutoBackedUp(outcome));
            if let Some(w) = waker {
                w();
            }
        })
        .is_err()
        {
            self.busy = None;
            self.rx = None;
        }
    }

    /// Cancels tracking of the current operation from the Task Center.
    pub(crate) fn cancel_running(&mut self) {
        self.busy = None;
        self.rx = None;
    }

    /// Re-reads `.pica-sync.toml` (or falls back to the default local Documents
    /// backup directory) and loads snapshots off the main thread without creating
    /// folders on disk until the user triggers a backup.
    pub(crate) fn refresh(&mut self) {
        if self.busy.is_some() {
            return;
        }
        self.loaded_once = true;
        self.busy = Some(SyncOpKind::Refresh);
        let root = self.workspace_root.clone();
        let default_cfg = self.default_local_config();
        let creds = Arc::clone(&self.credentials);
        let waker = self.waker.clone();
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        if spawn("pica-sync-refresh".to_owned(), move || {
            let result = match SyncRepoConfig::load_from_workspace(&root) {
                Ok(loaded) => {
                    let cfg = loaded.unwrap_or(default_cfg);
                    match load_snapshots_blocking(&root, &cfg, creds.as_ref()) {
                        Ok(snaps) => SyncWorkerResult::Loaded {
                            config: Some(cfg),
                            snapshots: snaps,
                            error: None,
                        },
                        Err(err) => SyncWorkerResult::Loaded {
                            config: Some(cfg),
                            snapshots: Vec::new(),
                            error: Some(err),
                        },
                    }
                }
                Err(err) => SyncWorkerResult::Loaded {
                    config: Some(default_cfg),
                    snapshots: Vec::new(),
                    error: Some(err.to_string()),
                },
            };
            let _ = tx.send(result);
            if let Some(w) = waker {
                w();
            }
        })
        .is_err()
        {
            self.busy = None;
            self.rx = None;
        }
    }

    /// Polls background worker completions, returning `(state_changed, host_actions)`.
    pub(crate) fn poll(&mut self) -> (bool, Vec<SyncHostAction>) {
        let mut changed = false;
        if let Some(rx) = &self.rx {
            match rx.try_recv() {
                Ok(result) => {
                    self.rx = None;
                    self.busy = None;
                    self.apply_worker_result(result);
                    changed = true;
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.rx = None;
                    self.busy = None;
                    changed = true;
                }
            }
        }
        let actions = std::mem::take(&mut self.pending_actions);
        if !actions.is_empty() {
            changed = true;
        }
        (changed, actions)
    }

    fn apply_worker_result(&mut self, result: SyncWorkerResult) {
        match result {
            SyncWorkerResult::Loaded {
                config,
                snapshots,
                error,
            } => {
                if let Some(cfg) = &config {
                    self.populate_form_from_config(cfg);
                    self.editing_config = false;
                } else {
                    self.editing_config = true;
                }
                self.config = config;
                self.snapshots = snapshots;
                self.notice = error.map(|e| (true, e));
            }
            SyncWorkerResult::Tested(Ok(count)) => {
                let msg = tr_text(
                    "sync.msg_test_ok",
                    &[("count".to_owned(), count.to_string())],
                    &format!("Connection verified ({count} snapshots)."),
                );
                self.notice = Some((false, msg.clone()));
                self.pending_actions.push(SyncHostAction::Toast {
                    is_error: false,
                    message: msg,
                });
            }
            SyncWorkerResult::Tested(Err(err)) => {
                self.notice = Some((true, err.clone()));
                self.pending_actions.push(SyncHostAction::Toast {
                    is_error: true,
                    message: err,
                });
            }
            SyncWorkerResult::BackedUp(Ok((report, snapshots))) => {
                let msg = tr_text(
                    "sync.msg_backup_done",
                    &[
                        ("files".to_owned(), report.total_files.to_string()),
                        ("uploaded".to_owned(), report.uploaded_blobs.to_string()),
                        ("deduped".to_owned(), format_bytes(report.deduped_bytes)),
                    ],
                    &format!(
                        "Backed up {} files ({} new blobs).",
                        report.total_files, report.uploaded_blobs
                    ),
                );
                self.last_backup = Some(report);
                self.snapshots = snapshots;
                self.last_auto_backup_at = Some(Instant::now());
                self.notice = Some((false, msg.clone()));
                self.pending_actions.push(SyncHostAction::Toast {
                    is_error: false,
                    message: msg,
                });
            }
            SyncWorkerResult::AutoBackedUp(Some((report, snapshots))) => {
                self.last_backup = Some(report);
                self.snapshots = snapshots;
                self.last_auto_backup_at = Some(Instant::now());
            }
            SyncWorkerResult::AutoBackedUp(None) => {
                self.last_auto_backup_at = Some(Instant::now());
            }
            SyncWorkerResult::BackedUp(Err(err)) => {
                self.notice = Some((true, err.clone()));
                self.pending_actions.push(SyncHostAction::Toast {
                    is_error: true,
                    message: err,
                });
            }
            SyncWorkerResult::Synced(Ok((report, snapshots))) => {
                let pulled = report.downloaded_files;
                let deleted = report.deleted_local_files;
                let msg = tr_text(
                    "sync.msg_sync_done",
                    &[
                        ("pulled".to_owned(), pulled.to_string()),
                        ("pushed".to_owned(), report.uploaded_blobs.to_string()),
                        (
                            "conflicts".to_owned(),
                            report.conflict_copies.len().to_string(),
                        ),
                    ],
                    &format!("Synced ({pulled} pulled)."),
                );
                self.last_sync = Some(report);
                self.snapshots = snapshots;
                self.notice = Some((false, msg.clone()));
                if pulled > 0 || deleted > 0 {
                    self.pending_actions.push(SyncHostAction::ReconcileOpenDocs);
                }
                self.pending_actions.push(SyncHostAction::Toast {
                    is_error: false,
                    message: msg,
                });
            }
            SyncWorkerResult::Synced(Err(err)) => {
                self.notice = Some((true, err.clone()));
                self.pending_actions.push(SyncHostAction::Toast {
                    is_error: true,
                    message: err,
                });
            }
            SyncWorkerResult::Restored(Ok(report)) => {
                let msg = tr_text(
                    "sync.msg_restore_done",
                    &[("files".to_owned(), report.restored_files.to_string())],
                    &format!("Restored {} files.", report.restored_files),
                );
                self.confirm_restore_id = None;
                self.notice = Some((false, msg.clone()));
                if report.restored_files > 0 {
                    self.pending_actions.push(SyncHostAction::ReconcileOpenDocs);
                }
                self.pending_actions.push(SyncHostAction::Toast {
                    is_error: false,
                    message: msg,
                });
            }
            SyncWorkerResult::Restored(Err(err)) => {
                self.notice = Some((true, err.clone()));
                self.pending_actions.push(SyncHostAction::Toast {
                    is_error: true,
                    message: err,
                });
            }
            SyncWorkerResult::GarbageCollected(Ok((report, snapshots))) => {
                let msg = tr_text(
                    "sync.msg_gc_done",
                    &[
                        ("removed".to_owned(), report.deleted_blobs.to_string()),
                        ("kept".to_owned(), report.kept_snapshots.to_string()),
                    ],
                    &format!("Removed {} blobs.", report.deleted_blobs),
                );
                self.last_gc = Some(report);
                self.snapshots = snapshots;
                self.notice = Some((false, msg.clone()));
                self.pending_actions.push(SyncHostAction::Toast {
                    is_error: false,
                    message: msg,
                });
            }
            SyncWorkerResult::GarbageCollected(Err(err)) => {
                self.notice = Some((true, err.clone()));
                self.pending_actions.push(SyncHostAction::Toast {
                    is_error: true,
                    message: err,
                });
            }
        }
    }

    fn populate_form_from_config(&mut self, cfg: &SyncRepoConfig) {
        self.auto_backup_enabled = cfg.auto_backup_on_save;
        self.auto_backup_interval_mins = cfg.auto_backup_interval_mins.max(5);
        match &cfg.backend {
            BackendConfig::S3 {
                endpoint,
                region,
                bucket,
                prefix,
                access_key_id,
                path_style,
            } => {
                self.backend_choice = BackendChoice::S3;
                self.s3_endpoint = TextEdit::new(endpoint.as_str());
                self.s3_region = TextEdit::new(region.as_str());
                self.s3_bucket = TextEdit::new(bucket.as_str());
                self.s3_prefix = TextEdit::new(prefix.as_str());
                self.s3_access_key = TextEdit::new(access_key_id.as_str());
                self.s3_path_style = *path_style;
            }
            BackendConfig::WebDav {
                base_url, username, ..
            } => {
                self.backend_choice = BackendChoice::WebDav;
                self.webdav_url = TextEdit::new(base_url.as_str());
                self.webdav_user = TextEdit::new(username.as_str());
            }
            BackendConfig::LocalDir { path } => {
                self.backend_choice = BackendChoice::LocalDir;
                self.local_path = TextEdit::new(path.to_string_lossy().into_owned());
            }
        }
    }

    /// Builds a validated [`SyncRepoConfig`] + [`RepoSecrets`] from the current form inputs.
    /// Encryption is intentionally kept off for maximum snapshot speed and zero passphrase friction.
    fn build_form_config_with_secret_lookup(
        &self,
        lookup_stored_secrets: bool,
    ) -> Result<(SyncRepoConfig, RepoSecrets), String> {
        let repo_id = self.config.as_ref().map_or_else(
            || {
                let seed = format!(
                    "{}:{}",
                    self.workspace_root.display(),
                    SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_nanos()
                );
                format!("pica-{}", &sha256_hex(seed.as_bytes())[..12])
            },
            |c| c.repo_id.clone(),
        );

        let mut secrets = RepoSecrets::default();
        if lookup_stored_secrets {
            if self.backend_choice == BackendChoice::S3 && self.s3_secret_key.text.trim().is_empty()
            {
                secrets.s3_secret_key = self
                    .credentials
                    .get(&repo_id, SecretSlot::S3SecretKey)
                    .ok()
                    .flatten();
            }
            if self.backend_choice == BackendChoice::WebDav
                && self.webdav_password.text.trim().is_empty()
            {
                secrets.webdav_password = self
                    .credentials
                    .get(&repo_id, SecretSlot::WebDavPassword)
                    .ok()
                    .flatten();
            }
        }
        let backend = match self.backend_choice {
            BackendChoice::S3 => {
                let endpoint = self.s3_endpoint.text.trim().to_owned();
                let bucket = self.s3_bucket.text.trim().to_owned();
                let access_key_id = self.s3_access_key.text.trim().to_owned();
                let region_raw = self.s3_region.text.trim();
                let region = if region_raw.is_empty() {
                    "auto".to_owned()
                } else {
                    region_raw.to_owned()
                };
                if endpoint.is_empty() || bucket.is_empty() || access_key_id.is_empty() {
                    return Err(tr("sync.err_missing_fields"));
                }
                let secret_input = self.s3_secret_key.text.trim();
                if !secret_input.is_empty() {
                    secrets.s3_secret_key = Some(SecretString::from(secret_input.to_owned()));
                } else if lookup_stored_secrets && secrets.s3_secret_key.is_none() {
                    return Err(tr("sync.err_missing_fields"));
                }
                BackendConfig::S3 {
                    endpoint,
                    region,
                    bucket,
                    prefix: self.s3_prefix.text.trim().to_owned(),
                    access_key_id,
                    path_style: self.s3_path_style,
                }
            }
            BackendChoice::WebDav => {
                let base_url = self.webdav_url.text.trim().to_owned();
                let username = self.webdav_user.text.trim().to_owned();
                if base_url.is_empty() || username.is_empty() {
                    return Err(tr("sync.err_missing_fields"));
                }
                let pw_input = self.webdav_password.text.trim();
                if !pw_input.is_empty() {
                    secrets.webdav_password = Some(SecretString::from(pw_input.to_owned()));
                } else if lookup_stored_secrets && secrets.webdav_password.is_none() {
                    return Err(tr("sync.err_missing_fields"));
                }
                BackendConfig::WebDav {
                    base_url,
                    username,
                    root_path: "PicaBackup".to_owned(),
                }
            }
            BackendChoice::LocalDir => {
                let raw = self.local_path.text.trim();
                let target = if raw.is_empty() {
                    match self.default_local_config().backend {
                        BackendConfig::LocalDir { path } => path,
                        _ => return Err(tr("sync.err_missing_fields")),
                    }
                } else {
                    PathBuf::from(raw)
                };
                BackendConfig::LocalDir { path: target }
            }
        };

        let mut cfg = SyncRepoConfig::new(repo_id, backend, false);
        cfg.auto_backup_on_save = self.auto_backup_enabled;
        cfg.auto_backup_interval_mins = self.auto_backup_interval_mins.max(5);
        Ok((cfg, secrets))
    }

    /// Saves form settings to `.pica-sync.toml` and secrets to [`SyncCredentialStore`].
    pub(crate) fn save_form(&mut self) -> Result<(), String> {
        let typed_s3 = !self.s3_secret_key.text.trim().is_empty();
        let typed_webdav = !self.webdav_password.text.trim().is_empty();
        let (cfg, secrets) = self.build_form_config_with_secret_lookup(true)?;
        if typed_s3 && let Some(s) = &secrets.s3_secret_key {
            self.credentials
                .set(&cfg.repo_id, SecretSlot::S3SecretKey, s)
                .map_err(|e| e.to_string())?;
        }
        if typed_webdav && let Some(p) = &secrets.webdav_password {
            self.credentials
                .set(&cfg.repo_id, SecretSlot::WebDavPassword, p)
                .map_err(|e| e.to_string())?;
        }
        cfg.save_to_workspace(&self.workspace_root)
            .map_err(|e| e.to_string())?;
        self.config = Some(cfg);
        self.editing_config = false;
        self.s3_secret_key = TextEdit::new("");
        self.webdav_password = TextEdit::new("");
        let msg = tr("sync.msg_config_saved");
        self.notice = Some((false, msg.clone()));
        self.pending_actions.push(SyncHostAction::Toast {
            is_error: false,
            message: msg,
        });
        self.refresh();
        Ok(())
    }

    /// Runs a live connectivity test against the currently edited form target.
    pub(crate) fn test_form_connection(&mut self) {
        if self.busy.is_some() {
            return;
        }
        let (cfg, mut secrets) = match self.build_form_config_with_secret_lookup(false) {
            Ok(pair) => pair,
            Err(err) => {
                self.notice = Some((true, err));
                return;
            }
        };
        self.busy = Some(SyncOpKind::TestConnection);
        self.notice = None;
        let root = self.workspace_root.clone();
        let creds = Arc::clone(&self.credentials);
        let waker = self.waker.clone();
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        if spawn("pica-sync-test".to_owned(), move || {
            let res = (|| -> Result<usize, String> {
                match &cfg.backend {
                    BackendConfig::S3 { .. } if secrets.s3_secret_key.is_none() => {
                        secrets.s3_secret_key = creds
                            .get(&cfg.repo_id, SecretSlot::S3SecretKey)
                            .ok()
                            .flatten();
                        if secrets.s3_secret_key.is_none() {
                            return Err(tr("sync.err_missing_fields"));
                        }
                    }
                    BackendConfig::WebDav { .. } if secrets.webdav_password.is_none() => {
                        secrets.webdav_password = creds
                            .get(&cfg.repo_id, SecretSlot::WebDavPassword)
                            .ok()
                            .flatten();
                        if secrets.webdav_password.is_none() {
                            return Err(tr("sync.err_missing_fields"));
                        }
                    }
                    _ => {}
                }
                let backend = open_backend(&cfg.backend, &secrets).map_err(|e| e.to_string())?;
                let engine = SyncEngine::open(&root, &cfg, backend.as_ref(), &secrets)
                    .map_err(|e| e.to_string())?;
                let snaps = engine.list_snapshots().map_err(|e| e.to_string())?;
                Ok(snaps.len())
            })();
            let _ = tx.send(SyncWorkerResult::Tested(res));
            if let Some(w) = waker {
                w();
            }
        })
        .is_err()
        {
            self.busy = None;
            self.rx = None;
        }
    }

    /// Requests a backup (asks host to save dirty documents first).
    pub(crate) fn request_backup(&mut self) {
        if self.busy.is_none() && self.config.is_some() {
            self.pending_actions
                .push(SyncHostAction::SaveAllThen(PendingSyncOp::Backup));
        }
    }

    /// Requests a 3-way bidirectional sync (asks host to save dirty documents first).
    pub(crate) fn request_sync(&mut self) {
        if self.busy.is_none() && self.config.is_some() {
            self.pending_actions
                .push(SyncHostAction::SaveAllThen(PendingSyncOp::Sync));
        }
    }

    /// Requests restoring `snapshot_id` (asks host to save dirty documents first).
    pub(crate) fn request_restore(&mut self, snapshot_id: String) {
        if self.busy.is_none() && self.config.is_some() {
            self.pending_actions
                .push(SyncHostAction::SaveAllThen(PendingSyncOp::Restore(
                    snapshot_id,
                )));
        }
    }

    /// Called by host when saving dirty documents failed before a sync operation.
    pub(crate) fn save_failed(&mut self) {
        let msg = tr("sync.err_save_dirty");
        self.notice = Some((true, msg.clone()));
        self.pending_actions.push(SyncHostAction::Toast {
            is_error: true,
            message: msg,
        });
    }

    /// Proceeds with `op` after the host has saved open documents.
    pub(crate) fn proceed(&mut self, op: PendingSyncOp) {
        let Some(cfg) = self.config.clone() else {
            return;
        };
        if self.busy.is_some() {
            return;
        }
        let op_kind = match &op {
            PendingSyncOp::Backup => SyncOpKind::Backup,
            PendingSyncOp::Sync => SyncOpKind::Sync,
            PendingSyncOp::Restore(_) => SyncOpKind::Restore,
        };
        self.busy = Some(op_kind);
        self.notice = None;
        let root = self.workspace_root.clone();
        let creds = Arc::clone(&self.credentials);
        let waker = self.waker.clone();
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        if spawn("pica-sync-op".to_owned(), move || {
            let result = match op {
                PendingSyncOp::Backup => {
                    let res = (|| -> Result<(BackupReport, Vec<SnapshotManifest>), String> {
                        if !root.join(CONFIG_FILE_NAME).exists() {
                            let _ = cfg.save_to_workspace(&root);
                        }
                        let secrets = load_required_secrets(&cfg, creds.as_ref())?;
                        let backend =
                            open_backend(&cfg.backend, &secrets).map_err(|e| e.to_string())?;
                        let engine = SyncEngine::open(&root, &cfg, backend.as_ref(), &secrets)
                            .map_err(|e| e.to_string())?;
                        let report = engine
                            .backup("Desktop backup", |_| {})
                            .map_err(|e| e.to_string())?;
                        let snaps = engine.list_snapshots().map_err(|e| e.to_string())?;
                        Ok((report, snaps))
                    })();
                    SyncWorkerResult::BackedUp(res)
                }
                PendingSyncOp::Sync => {
                    let res = (|| -> Result<(SyncReport, Vec<SnapshotManifest>), String> {
                        let secrets = load_required_secrets(&cfg, creds.as_ref())?;
                        let backend =
                            open_backend(&cfg.backend, &secrets).map_err(|e| e.to_string())?;
                        let engine = SyncEngine::open(&root, &cfg, backend.as_ref(), &secrets)
                            .map_err(|e| e.to_string())?;
                        let report = engine
                            .sync(ConflictPolicy::KeepBoth, "Desktop sync", |_| {})
                            .map_err(|e| e.to_string())?;
                        let snaps = engine.list_snapshots().map_err(|e| e.to_string())?;
                        Ok((report, snaps))
                    })();
                    SyncWorkerResult::Synced(res)
                }
                PendingSyncOp::Restore(snapshot_id) => {
                    let res = (|| -> Result<RestoreReport, String> {
                        let secrets = load_required_secrets(&cfg, creds.as_ref())?;
                        let backend =
                            open_backend(&cfg.backend, &secrets).map_err(|e| e.to_string())?;
                        let engine = SyncEngine::open(&root, &cfg, backend.as_ref(), &secrets)
                            .map_err(|e| e.to_string())?;
                        engine
                            .restore(&snapshot_id, None, |_| {})
                            .map_err(|e| e.to_string())
                    })();
                    SyncWorkerResult::Restored(res)
                }
            };
            let _ = tx.send(result);
            if let Some(w) = waker {
                w();
            }
        })
        .is_err()
        {
            self.busy = None;
            self.rx = None;
        }
    }

    /// Runs remote garbage collection to prune old snapshots & unreferenced blobs.
    pub(crate) fn request_gc(&mut self) {
        let Some(cfg) = self.config.clone() else {
            return;
        };
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(SyncOpKind::Gc);
        self.notice = None;
        let root = self.workspace_root.clone();
        let creds = Arc::clone(&self.credentials);
        let waker = self.waker.clone();
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        if spawn("pica-sync-gc".to_owned(), move || {
            let res = (|| -> Result<(GcReport, Vec<SnapshotManifest>), String> {
                let secrets = load_required_secrets(&cfg, creds.as_ref())?;
                let backend = open_backend(&cfg.backend, &secrets).map_err(|e| e.to_string())?;
                let engine = SyncEngine::open(&root, &cfg, backend.as_ref(), &secrets)
                    .map_err(|e| e.to_string())?;
                let report = engine
                    .garbage_collect(cfg.keep_snapshots)
                    .map_err(|e| e.to_string())?;
                let snaps = engine.list_snapshots().map_err(|e| e.to_string())?;
                Ok((report, snaps))
            })();
            let _ = tx.send(SyncWorkerResult::GarbageCollected(res));
            if let Some(w) = waker {
                w();
            }
        })
        .is_err()
        {
            self.busy = None;
            self.rx = None;
        }
    }
}

/// Queries only the OS Keychain slots actually needed by `cfg` so unencrypted
/// local-folder backups never touch platform keyring services.
fn load_required_secrets(
    cfg: &SyncRepoConfig,
    creds: &dyn SyncCredentialStore,
) -> Result<RepoSecrets, String> {
    let mut secrets = RepoSecrets::default();
    match &cfg.backend {
        BackendConfig::S3 { .. } => {
            secrets.s3_secret_key = creds
                .get(&cfg.repo_id, SecretSlot::S3SecretKey)
                .map_err(|e| e.to_string())?;
        }
        BackendConfig::WebDav { .. } => {
            secrets.webdav_password = creds
                .get(&cfg.repo_id, SecretSlot::WebDavPassword)
                .map_err(|e| e.to_string())?;
        }
        BackendConfig::LocalDir { .. } => {}
    }
    if cfg.encrypted {
        secrets.e2ee_passphrase = creds
            .get(&cfg.repo_id, SecretSlot::E2eePassphrase)
            .map_err(|e| e.to_string())?;
    }
    Ok(secrets)
}

fn default_local_config_for(workspace_root: &Path, isolated: bool) -> SyncRepoConfig {
    if isolated {
        let test_backup_root = workspace_root
            .parent()
            .unwrap_or(workspace_root)
            .join(".pica-test-backups");
        SyncRepoConfig::default_local_for_workspace_in(workspace_root, &test_backup_root)
    } else {
        SyncRepoConfig::default_local_for_workspace(workspace_root)
    }
}

fn load_snapshots_blocking(
    root: &Path,
    cfg: &SyncRepoConfig,
    creds: &dyn SyncCredentialStore,
) -> Result<Vec<SnapshotManifest>, String> {
    // Avoid creating the default local backup folder or `repo.json` until the user
    // actually runs their first backup.
    if let BackendConfig::LocalDir { path } = &cfg.backend
        && !path.join("repo.json").exists()
    {
        return Ok(Vec::new());
    }
    let secrets = load_required_secrets(cfg, creds)?;
    let backend = open_backend(&cfg.backend, &secrets).map_err(|e| e.to_string())?;
    let engine =
        SyncEngine::open(root, cfg, backend.as_ref(), &secrets).map_err(|e| e.to_string())?;
    engine.list_snapshots().map_err(|e| e.to_string())
}

fn run_quiet_auto_backup_blocking(
    root: &Path,
    cfg: &SyncRepoConfig,
    creds: &dyn SyncCredentialStore,
) -> Option<(BackupReport, Vec<SnapshotManifest>)> {
    let secrets = load_required_secrets(cfg, creds).ok()?;
    let backend = open_backend(&cfg.backend, &secrets).ok()?;
    let engine = SyncEngine::open(root, cfg, backend.as_ref(), &secrets).ok()?;
    let report = engine.backup("Auto backup", |_| {}).ok()?;
    if report.unchanged {
        return None;
    }
    let snapshots = engine.list_snapshots().unwrap_or_default();
    Some((report, snapshots))
}

fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    let b = bytes as f64;
    if b >= GIB {
        format!("{:.2} GB", b / GIB)
    } else if b >= MIB {
        format!("{:.1} MB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

fn format_timestamp(secs: u64) -> String {
    DateTime::from_timestamp(secs as i64, 0)
        .map(|utc| {
            utc.with_timezone(&Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|| secs.to_string())
}

/// Renders Backup & Sync natively inside **Settings → Backup & Sync**
/// (`max_w(720.0)` settings card), including Automatic Background Backup
/// controls, storage backend configuration, and snapshot history.
pub(crate) fn settings_card_view<S: 'static>(
    panel: &SyncPanelState,
    theme: WorkbenchTheme,
    lens: impl Fn(&mut S) -> &mut SyncPanelState + Clone + 'static,
) -> El {
    let kit = theme.kit();
    let busy = panel.busy.is_some();

    let mut header_actions = row().gap(4.0).items_center();
    if panel.config.is_some() && !panel.editing_config {
        let l_ref = lens.clone();
        header_actions = header_actions
            .child(
                row()
                    .key("sync-refresh-btn")
                    .role("button")
                    .label(tr("sync.refresh"))
                    .focusable(true)
                    .size(24.0, 24.0)
                    .center()
                    .radius(5.0)
                    .hover(theme.hover)
                    .cursor(Cursor::Pointer)
                    .on_press(move |s: &mut S| l_ref(s).refresh())
                    .child(icon(&ICON_REFRESH, 13.0).color(theme.muted).a11y_hidden()),
            )
            .child({
                let l_cfg = lens.clone();
                row()
                    .key("sync-edit-config-btn")
                    .role("button")
                    .label(tr("sync.configure"))
                    .focusable(true)
                    .size(24.0, 24.0)
                    .center()
                    .radius(5.0)
                    .hover(theme.hover)
                    .cursor(Cursor::Pointer)
                    .on_press(move |s: &mut S| {
                        let p = l_cfg(s);
                        if let Some(cfg) = p.config.clone() {
                            p.populate_form_from_config(&cfg);
                        }
                        p.editing_config = true;
                    })
                    .child(icon(&ICON_SLIDERS, 13.0).color(theme.muted).a11y_hidden())
            });
    }

    let header = row()
        .key("sync-panel-header")
        .w_full()
        .items_center()
        .justify_between()
        .child(
            row()
                .gap(7.0)
                .items_center()
                .child(icon(&ICON_CLOUD_SYNC, 15.0).color(theme.accent))
                .child(
                    text(tr("sync.panel"))
                        .font(TextStyle::new(15.0, 620.0).lh(20.0))
                        .color(theme.ink),
                ),
        )
        .child(header_actions);

    let mut content = col().w_full().min_w(0.0).gap(12.0).child(header);

    // Automatic background backup card (always accessible so users set it once and forget it).
    let auto_enabled = panel
        .config
        .as_ref()
        .map_or(panel.auto_backup_enabled, |c| c.auto_backup_on_save);
    let auto_mins = panel
        .config
        .as_ref()
        .map_or(panel.auto_backup_interval_mins, |c| {
            c.auto_backup_interval_mins
        })
        .max(5);
    let l_auto_toggle = lens.clone();
    let mut auto_card = col()
        .key("sync-auto-backup-card")
        .w_full()
        .min_w(0.0)
        .px(12.0)
        .py(10.0)
        .gap(8.0)
        .radius(8.0)
        .fill(theme.sunken)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .justify_between()
                .gap(12.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text(tr("media_vault.auto_backup_title"))
                                .font(TextStyle::new(12.0, 560.0).lh(16.0))
                                .color(theme.ink),
                        )
                        .child(
                            text(tr("media_vault.auto_backup_hint"))
                                .w_full()
                                .min_w(0.0)
                                .font(TextStyle::new(11.0, 420.0).lh(15.5))
                                .color(theme.muted)
                                .wrap_anywhere(),
                        ),
                )
                .child(
                    crate::theme::pica_switch(
                        auto_enabled,
                        tr("media_vault.auto_backup_title"),
                        false,
                        busy,
                        theme,
                        move |s: &mut S| l_auto_toggle(s).set_auto_backup_enabled(!auto_enabled),
                    )
                    .key("sync-auto-backup-switch"),
                ),
        );

    if auto_enabled {
        let mut interval_row = row()
            .w_full()
            .min_w(0.0)
            .items_center()
            .justify_between()
            .gap(8.0)
            .child(
                text(tr("media_vault.auto_backup_interval"))
                    .font(theme.detail)
                    .color(theme.muted),
            );
        let mut pills = row().px(2.0).py(2.0).gap(2.0).radius(6.0).fill(theme.paper);
        for mins in [15_u32, 30, 60, 120] {
            let active = auto_mins == mins;
            let label = if mins == 60 {
                tr("media_vault.auto_backup_every_hour")
            } else if mins % 60 == 0 {
                tr_text(
                    "media_vault.auto_backup_every_hours",
                    &[("hours".to_owned(), (mins / 60).to_string())],
                    &format!("{} hours", mins / 60),
                )
            } else {
                tr_text(
                    "media_vault.auto_backup_every_mins",
                    &[("mins".to_owned(), mins.to_string())],
                    &format!("{mins} min"),
                )
            };
            let l_int = lens.clone();
            pills = pills.child(
                row()
                    .key(format!("sync-auto-interval-{mins}"))
                    .role("button")
                    .label(label.clone())
                    .checked(active)
                    .focusable(true)
                    .h(22.0)
                    .px(9.0)
                    .center()
                    .radius(4.5)
                    .cursor(Cursor::Pointer)
                    .fill(if active {
                        theme.active_tab
                    } else {
                        Color::TRANSPARENT
                    })
                    .hover(theme.hover)
                    .on_press(move |s: &mut S| l_int(s).set_auto_backup_interval(mins))
                    .child(
                        text(label)
                            .font(TextStyle::new(11.0, if active { 540.0 } else { 420.0 }).lh(14.0))
                            .color(if active { theme.ink } else { theme.muted })
                            .a11y_hidden(),
                    ),
            );
        }
        interval_row = interval_row.child(pills);
        auto_card = auto_card.child(interval_row);
    }
    content = content.child(auto_card);

    if let Some(op) = panel.busy {
        let label_key = match op {
            SyncOpKind::Refresh => "sync.busy_refresh",
            SyncOpKind::TestConnection => "sync.busy_test",
            SyncOpKind::Backup => "sync.busy_backup",
            SyncOpKind::Sync => "sync.busy_sync",
            SyncOpKind::Restore => "sync.busy_restore",
            SyncOpKind::Gc => "sync.busy_gc",
        };
        content = content.child(
            col()
                .key("sync-busy-banner")
                .w_full()
                .min_w(0.0)
                .px(10.0)
                .py(7.0)
                .radius(6.0)
                .fill(theme.accent.alpha(if theme.dark { 0.14 } else { 0.10 }))
                .child(
                    text(tr(label_key))
                        .w_full()
                        .min_w(0.0)
                        .font(theme.detail)
                        .color(theme.ink)
                        .wrap_anywhere(),
                ),
        );
    }

    if let Some((is_error, msg)) = &panel.notice {
        let tint = if *is_error { theme.error } else { theme.saved };
        content = content.child(
            col()
                .key("sync-notice-banner")
                .w_full()
                .min_w(0.0)
                .px(10.0)
                .py(7.0)
                .radius(6.0)
                .fill(tint.alpha(if theme.dark { 0.14 } else { 0.10 }))
                .child(
                    text(msg.clone())
                        .w_full()
                        .min_w(0.0)
                        .font(theme.detail)
                        .color(tint)
                        .wrap_anywhere(),
                ),
        );
    }

    if panel.config.is_none() || panel.editing_config {
        content = content.child(config_form_view(panel, theme, &kit, busy, lens));
    } else if let Some(cfg) = &panel.config {
        content = content.child(dashboard_view(panel, cfg, theme, &kit, busy, lens));
    }

    col()
        .key("settings-card-backup")
        .w_full()
        .min_w(0.0)
        .max_w(720.0)
        .px(20.0)
        .py(16.0)
        .radius(10.0)
        .fill(theme.paper)
        .border(1.0, theme.rule)
        .child(content)
}

/// Renders the native Rune Backup & Sync sidebar panel.
#[cfg(test)]
#[allow(dead_code)]
pub(crate) fn view<S: 'static>(
    panel: &SyncPanelState,
    theme: WorkbenchTheme,
    lens: impl Fn(&mut S) -> &mut SyncPanelState + Clone + 'static,
) -> El {
    let kit = theme.kit();
    let busy = panel.busy.is_some();

    let mut header_actions = row().gap(4.0).items_center();
    if panel.config.is_some() && !panel.editing_config {
        let l_ref = lens.clone();
        header_actions = header_actions
            .child(
                row()
                    .key("sync-refresh-btn")
                    .role("button")
                    .label(tr("sync.refresh"))
                    .focusable(true)
                    .size(24.0, 24.0)
                    .center()
                    .radius(5.0)
                    .hover(theme.hover)
                    .cursor(Cursor::Pointer)
                    .on_press(move |s: &mut S| l_ref(s).refresh())
                    .child(icon(&ICON_REFRESH, 13.0).color(theme.muted).a11y_hidden()),
            )
            .child({
                let l_cfg = lens.clone();
                row()
                    .key("sync-edit-config-btn")
                    .role("button")
                    .label(tr("sync.configure"))
                    .focusable(true)
                    .size(24.0, 24.0)
                    .center()
                    .radius(5.0)
                    .hover(theme.hover)
                    .cursor(Cursor::Pointer)
                    .on_press(move |s: &mut S| {
                        let p = l_cfg(s);
                        if let Some(cfg) = p.config.clone() {
                            p.populate_form_from_config(&cfg);
                        }
                        p.editing_config = true;
                    })
                    .child(icon(&ICON_SLIDERS, 13.0).color(theme.muted).a11y_hidden())
            });
    }

    let header = row()
        .key("sync-panel-header")
        .w_full()
        .px(12.0)
        .py(9.0)
        .items_center()
        .justify_between()
        .child(
            row()
                .gap(6.0)
                .items_center()
                .child(icon(&ICON_CLOUD_SYNC, 14.0).color(theme.accent))
                .child(
                    text(tr("sync.panel"))
                        .font(TextStyle::new(12.5, 600.0).lh(17.0))
                        .color(theme.ink),
                ),
        )
        .child(header_actions);

    let mut content = col().w_full().px(12.0).pb(16.0).gap(10.0);

    if let Some(op) = panel.busy {
        let label_key = match op {
            SyncOpKind::Refresh => "sync.busy_refresh",
            SyncOpKind::TestConnection => "sync.busy_test",
            SyncOpKind::Backup => "sync.busy_backup",
            SyncOpKind::Sync => "sync.busy_sync",
            SyncOpKind::Restore => "sync.busy_restore",
            SyncOpKind::Gc => "sync.busy_gc",
        };
        content = content.child(
            col()
                .key("sync-busy-banner")
                .w_full()
                .min_w(0.0)
                .px(10.0)
                .py(7.0)
                .radius(6.0)
                .fill(theme.accent.alpha(if theme.dark { 0.14 } else { 0.10 }))
                .child(
                    text(tr(label_key))
                        .w_full()
                        .min_w(0.0)
                        .font(theme.detail)
                        .color(theme.ink)
                        .wrap_anywhere(),
                ),
        );
    }

    if let Some((is_error, msg)) = &panel.notice {
        let tint = if *is_error { theme.error } else { theme.saved };
        content = content.child(
            col()
                .key("sync-notice-banner")
                .w_full()
                .min_w(0.0)
                .px(10.0)
                .py(7.0)
                .radius(6.0)
                .fill(tint.alpha(if theme.dark { 0.14 } else { 0.10 }))
                .child(
                    text(msg.clone())
                        .w_full()
                        .min_w(0.0)
                        .font(theme.detail)
                        .color(tint)
                        .wrap_anywhere(),
                ),
        );
    }

    if panel.config.is_none() || panel.editing_config {
        content = content.child(config_form_view(panel, theme, &kit, busy, lens));
    } else if let Some(cfg) = &panel.config {
        content = content.child(dashboard_view(panel, cfg, theme, &kit, busy, lens));
    }

    col()
        .key(SYNC_SIDEBAR_KEY)
        .w_full()
        .h_full()
        .min_h(0.0)
        .fill(theme.canvas)
        .child(header)
        .child(
            col()
                .key("sync-sidebar-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(content),
        )
}

fn config_form_view<S: 'static>(
    panel: &SyncPanelState,
    theme: WorkbenchTheme,
    kit: &rune_kit::Kit,
    busy: bool,
    lens: impl Fn(&mut S) -> &mut SyncPanelState + Clone + 'static,
) -> El {
    let mut form = col().key("sync-config-form").w_full().gap(10.0).child(
        text(tr("sync.subtitle"))
            .font(theme.detail)
            .color(theme.muted)
            .wrap_anywhere(),
    );

    // Pure-tonal 3-way storage target switcher (Local Folder first & default, zero borders).
    let tabs = [
        (
            BackendChoice::LocalDir,
            "sync-tab-local",
            tr("sync.backend_local"),
        ),
        (BackendChoice::S3, "sync-tab-s3", tr("sync.backend_s3")),
        (
            BackendChoice::WebDav,
            "sync-tab-webdav",
            tr("sync.backend_webdav"),
        ),
    ];
    let mut selector = row()
        .key("sync-backend-selector")
        .w_full()
        .px(3.0)
        .py(3.0)
        .gap(3.0)
        .radius(7.0)
        .fill(theme.sunken);
    for (choice, key, label) in tabs {
        let active = panel.backend_choice == choice;
        let l = lens.clone();
        selector = selector.child(
            row()
                .key(key)
                .role("button")
                .label(label.clone())
                .checked(active)
                .focusable(true)
                .grow(1.0)
                .min_w(0.0)
                .h(26.0)
                .center()
                .radius(5.0)
                .cursor(Cursor::Pointer)
                .fill(if active {
                    theme.raised
                } else {
                    Color::TRANSPARENT
                })
                .hover(if active { theme.raised } else { theme.hover })
                .on_press(move |s: &mut S| {
                    l(s).backend_choice = choice;
                })
                .child(
                    text(label)
                        .font(TextStyle::new(11.5, if active { 560.0 } else { 440.0 }).lh(15.0))
                        .color(if active { theme.ink } else { theme.muted })
                        .truncate()
                        .a11y_hidden(),
                ),
        );
    }
    form = form.child(selector);

    match panel.backend_choice {
        BackendChoice::S3 => {
            form = form
                .child(field_box(
                    "sync-s3-endpoint",
                    tr("sync.s3_endpoint"),
                    &panel.s3_endpoint,
                    false,
                    theme,
                    kit,
                    {
                        let l = lens.clone();
                        move |s: &mut S| &mut l(s).s3_endpoint
                    },
                ))
                .child(field_box(
                    "sync-s3-bucket",
                    tr("sync.s3_bucket"),
                    &panel.s3_bucket,
                    false,
                    theme,
                    kit,
                    {
                        let l = lens.clone();
                        move |s: &mut S| &mut l(s).s3_bucket
                    },
                ))
                .child(field_box(
                    "sync-s3-region",
                    tr("sync.s3_region"),
                    &panel.s3_region,
                    false,
                    theme,
                    kit,
                    {
                        let l = lens.clone();
                        move |s: &mut S| &mut l(s).s3_region
                    },
                ))
                .child(field_box(
                    "sync-s3-prefix",
                    tr("sync.s3_prefix"),
                    &panel.s3_prefix,
                    false,
                    theme,
                    kit,
                    {
                        let l = lens.clone();
                        move |s: &mut S| &mut l(s).s3_prefix
                    },
                ))
                .child(field_box(
                    "sync-s3-access-key",
                    tr("sync.s3_access_key"),
                    &panel.s3_access_key,
                    false,
                    theme,
                    kit,
                    {
                        let l = lens.clone();
                        move |s: &mut S| &mut l(s).s3_access_key
                    },
                ))
                .child(field_box(
                    "sync-s3-secret-key",
                    tr("sync.s3_secret_key"),
                    &panel.s3_secret_key,
                    true,
                    theme,
                    kit,
                    {
                        let l = lens.clone();
                        move |s: &mut S| &mut l(s).s3_secret_key
                    },
                ))
                .child({
                    let l = lens.clone();
                    crate::theme::pica_switch(
                        panel.s3_path_style,
                        tr("sync.s3_path_style"),
                        true,
                        false,
                        theme,
                        move |s: &mut S| {
                            let p = l(s);
                            p.s3_path_style = !p.s3_path_style;
                        },
                    )
                    .key("sync-s3-path-style")
                });
        }
        BackendChoice::WebDav => {
            form = form
                .child(field_box(
                    "sync-webdav-url",
                    tr("sync.webdav_url"),
                    &panel.webdav_url,
                    false,
                    theme,
                    kit,
                    {
                        let l = lens.clone();
                        move |s: &mut S| &mut l(s).webdav_url
                    },
                ))
                .child(field_box(
                    "sync-webdav-user",
                    tr("sync.webdav_user"),
                    &panel.webdav_user,
                    false,
                    theme,
                    kit,
                    {
                        let l = lens.clone();
                        move |s: &mut S| &mut l(s).webdav_user
                    },
                ))
                .child(field_box(
                    "sync-webdav-pass",
                    tr("sync.webdav_password"),
                    &panel.webdav_password,
                    true,
                    theme,
                    kit,
                    {
                        let l = lens.clone();
                        move |s: &mut S| &mut l(s).webdav_password
                    },
                ));
        }
        BackendChoice::LocalDir => {
            let l_browse = lens.clone();
            let l_reset = lens.clone();
            form = form
                .child(field_box(
                    "sync-local-path",
                    tr("sync.local_path"),
                    &panel.local_path,
                    false,
                    theme,
                    kit,
                    {
                        let l = lens.clone();
                        move |s: &mut S| &mut l(s).local_path
                    },
                ))
                .child(
                    row()
                        .gap(6.0)
                        .items_center()
                        .child(
                            Button::new(tr("sync.browse_folder"))
                                .variant(ButtonVariant::Ghost)
                                .control_size(ControlSize::Small)
                                .on_press_tx(move |_s: &mut S, tx: &mut Tx| {
                                    let l_cb = l_browse.clone();
                                    let options = FileDialogOptions {
                                        title: tr("sync.local_path"),
                                        ..FileDialogOptions::default()
                                    };
                                    tx.open_folder(options, move |state: &mut S, result, _| {
                                        if let Ok(Some(dir)) = result {
                                            l_cb(state).local_path =
                                                TextEdit::new(dir.to_string_lossy().into_owned());
                                        }
                                    });
                                })
                                .build(kit)
                                .key("sync-local-browse-btn"),
                        )
                        .child(
                            Button::new(tr("sync.reset_default_local"))
                                .variant(ButtonVariant::Ghost)
                                .control_size(ControlSize::Small)
                                .on_press(move |s: &mut S| {
                                    let p = l_reset(s);
                                    if let BackendConfig::LocalDir { path } =
                                        p.default_local_config().backend
                                    {
                                        p.local_path =
                                            TextEdit::new(path.to_string_lossy().into_owned());
                                    }
                                })
                                .build(kit)
                                .key("sync-local-default-btn"),
                        ),
                );
        }
    }

    if panel.backend_choice != BackendChoice::LocalDir {
        form = form.child(
            text(tr("sync.keychain_hint"))
                .font(TextStyle::new(11.0, 420.0).lh(15.5))
                .color(theme.muted)
                .wrap_anywhere(),
        );
    }

    let l_save = lens.clone();
    let l_test = lens.clone();
    let mut actions = row()
        .w_full()
        .gap(6.0)
        .items_center()
        .child(
            Button::new(tr("sync.save_config"))
                .variant(ButtonVariant::Submit)
                .control_size(ControlSize::Small)
                .disabled(busy)
                .on_press(move |s: &mut S| {
                    let p = l_save(s);
                    if let Err(err) = p.save_form() {
                        p.notice = Some((true, err));
                    }
                })
                .build(kit)
                .key("sync-save-config-btn"),
        )
        .child(
            Button::new(tr("sync.test_connection"))
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .disabled(busy)
                .on_press(move |s: &mut S| l_test(s).test_form_connection())
                .build(kit)
                .key("sync-test-btn"),
        );

    if panel.config.is_some() {
        let l_cancel = lens.clone();
        actions = actions.child(
            Button::new(tr("sync.cancel"))
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut S| {
                    l_cancel(s).editing_config = false;
                })
                .build(kit)
                .key("sync-cancel-edit-btn"),
        );
    }

    form.child(actions)
}

fn dashboard_view<S: 'static>(
    panel: &SyncPanelState,
    cfg: &SyncRepoConfig,
    theme: WorkbenchTheme,
    kit: &rune_kit::Kit,
    busy: bool,
    lens: impl Fn(&mut S) -> &mut SyncPanelState + Clone + 'static,
) -> El {
    let backend_label = match &cfg.backend {
        BackendConfig::S3 { .. } => tr("sync.backend_s3"),
        BackendConfig::WebDav { .. } => tr("sync.backend_webdav"),
        BackendConfig::LocalDir { .. } => tr("sync.backend_local"),
    };

    let mut badges = row()
        .gap(5.0)
        .items_center()
        .child(
            Badge::new(backend_label)
                .variant(BadgeVariant::Accent)
                .build(kit),
        )
        .child(
            Badge::new(tr("sync.badge_dedup"))
                .variant(BadgeVariant::Neutral)
                .build(kit),
        );
    if cfg.encrypted {
        badges = badges.child(
            Badge::new(tr("sync.badge_encrypted"))
                .variant(BadgeVariant::Accent)
                .build(kit),
        );
    }

    let summary_card = col()
        .key("sync-summary-card")
        .w_full()
        .min_w(0.0)
        .px(10.0)
        .py(10.0)
        .gap(6.0)
        .radius(8.0)
        .fill(theme.paper)
        .clip_rounded(8.0)
        .child(badges)
        .child(
            text(cfg.backend.display_target())
                .font(theme.detail)
                .color(theme.ink)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere(),
        );

    let l_backup = lens.clone();
    let l_sync = lens.clone();
    let l_gc = lens.clone();
    let primary_actions = row()
        .w_full()
        .gap(6.0)
        .items_center()
        .child(
            Button::new(tr("sync.backup_now"))
                .variant(ButtonVariant::Submit)
                .control_size(ControlSize::Small)
                .disabled(busy)
                .on_press(move |s: &mut S| l_backup(s).request_backup())
                .build(kit)
                .key("sync-backup-now-btn"),
        )
        .child(
            Button::new(tr("sync.sync_now"))
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Small)
                .disabled(busy)
                .on_press(move |s: &mut S| l_sync(s).request_sync())
                .build(kit)
                .key("sync-sync-now-btn"),
        );

    let utility_actions = row().w_full().gap(6.0).items_center().child(
        Button::new(tr("sync.gc_now"))
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .disabled(busy)
            .on_press(move |s: &mut S| l_gc(s).request_gc())
            .build(kit)
            .key("sync-gc-btn"),
    );

    let mut snap_section = col()
        .key("sync-snapshots-section")
        .w_full()
        .gap(6.0)
        .pt(4.0)
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .child(
                    text(tr("sync.snapshots_title"))
                        .font(TextStyle::new(11.5, 600.0).lh(16.0))
                        .color(theme.muted),
                )
                .child(
                    text(panel.snapshots.len().to_string())
                        .font(theme.detail)
                        .color(theme.muted),
                ),
        );

    if panel.snapshots.is_empty() {
        snap_section = snap_section.child(
            col()
                .key("sync-snapshots-empty")
                .w_full()
                .px(10.0)
                .py(10.0)
                .radius(7.0)
                .fill(theme.paper)
                .child(
                    text(tr("sync.snapshots_empty"))
                        .font(theme.detail)
                        .color(theme.muted)
                        .wrap_anywhere(),
                ),
        );
    } else {
        for (idx, snap) in panel.snapshots.iter().take(20).enumerate() {
            let snap_id = snap.id.clone();
            let confirming = panel.confirm_restore_id.as_deref() == Some(snap.id.as_str());
            let meta = tr_text(
                "sync.snapshot_meta",
                &[
                    ("files".to_owned(), snap.entries.len().to_string()),
                    ("size".to_owned(), format_bytes(snap.total_bytes)),
                ],
                &format!(
                    "{} files · {}",
                    snap.entries.len(),
                    format_bytes(snap.total_bytes)
                ),
            );

            let mut card = col()
                .key(format!("sync-snapshot-{idx}"))
                .w_full()
                .px(9.0)
                .py(9.0)
                .gap(4.0)
                .radius(7.0)
                .fill(theme.paper)
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(6.0)
                        .child(
                            text(format_timestamp(snap.created_at_secs))
                                .font(TextStyle::new(12.0, 560.0).lh(16.0))
                                .color(theme.ink)
                                .truncate(),
                        )
                        .child({
                            let l = lens.clone();
                            let id_click = snap_id.clone();
                            Button::new(tr("sync.restore"))
                                .variant(ButtonVariant::Ghost)
                                .control_size(ControlSize::Small)
                                .disabled(busy)
                                .on_press(move |s: &mut S| {
                                    l(s).confirm_restore_id = Some(id_click.clone());
                                })
                                .build(kit)
                                .key(format!("sync-restore-ask-{idx}"))
                        }),
                )
                .child(
                    text(format!("{} · {}", snap.device, meta))
                        .font(TextStyle::new(11.0, 420.0).lh(15.0))
                        .color(theme.muted)
                        .wrap_anywhere(),
                );

            if confirming {
                let l_go = lens.clone();
                let l_no = lens.clone();
                let id_go = snap_id.clone();
                card = card.child(
                    col()
                        .key(format!("sync-restore-confirm-{idx}"))
                        .w_full()
                        .pt(4.0)
                        .gap(6.0)
                        .child(
                            text(tr("sync.confirm_restore_prompt"))
                                .font(theme.detail)
                                .color(theme.warning)
                                .wrap_anywhere(),
                        )
                        .child(
                            row()
                                .gap(6.0)
                                .child(
                                    Button::new(tr("sync.confirm_restore_btn"))
                                        .variant(ButtonVariant::Submit)
                                        .control_size(ControlSize::Small)
                                        .disabled(busy)
                                        .on_press(move |s: &mut S| {
                                            l_go(s).request_restore(id_go.clone());
                                        })
                                        .build(kit)
                                        .key(format!("sync-restore-go-{idx}")),
                                )
                                .child(
                                    Button::new(tr("sync.cancel"))
                                        .variant(ButtonVariant::Ghost)
                                        .control_size(ControlSize::Small)
                                        .on_press(move |s: &mut S| {
                                            l_no(s).confirm_restore_id = None;
                                        })
                                        .build(kit)
                                        .key(format!("sync-restore-cancel-{idx}")),
                                ),
                        ),
                );
            }
            snap_section = snap_section.child(card);
        }
    }

    col()
        .key("sync-dashboard")
        .w_full()
        .gap(8.0)
        .child(summary_card)
        .child(primary_actions)
        .child(utility_actions)
        .child(snap_section)
}

fn field_box<S: 'static>(
    key: &'static str,
    label: String,
    edit: &TextEdit,
    secret: bool,
    theme: WorkbenchTheme,
    kit: &rune_kit::Kit,
    mut_edit: impl for<'a> Fn(&'a mut S) -> &'a mut TextEdit + 'static,
) -> El {
    let mut input = TextInput::new(edit)
        .label(label.clone())
        .width(None)
        .on_edit(mut_edit);
    if secret {
        input = input.secure();
    }
    col()
        .w_full()
        .gap(3.0)
        .child(
            text(label)
                .font(TextStyle::new(11.5, 500.0).lh(15.0))
                .color(theme.muted),
        )
        .child(input.build(kit).key(key))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn wait_until_idle(panel: &mut SyncPanelState) -> Vec<SyncHostAction> {
        let mut collected = Vec::new();
        for _ in 0..200 {
            let (_, actions) = panel.poll();
            collected.extend(actions);
            if !panel.is_running() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let (_, actions) = panel.poll();
        collected.extend(actions);
        collected
    }

    #[test]
    fn sync_panel_defaults_to_unencrypted_local_backup_and_roundtrips_immediately() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("notes");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(ws.join("hello.md"), "# Hello Sync\n\nOriginal copy.\n").unwrap();

        // Out of the box: ready to back up locally with zero setup, unencrypted,
        // manual by default, and 1-hour interval when scheduled backup is enabled.
        let mut panel = SyncPanelState::new(&ws, true);
        assert_eq!(panel.backend_choice, BackendChoice::LocalDir);
        assert!(!panel.editing_config);
        let default_cfg = panel.config().expect("default local config");
        assert!(!default_cfg.encrypted);
        assert!(!default_cfg.auto_backup_on_save);
        assert_eq!(default_cfg.auto_backup_interval_mins, 60);
        assert!(matches!(
            default_cfg.backend,
            BackendConfig::LocalDir { .. }
        ));

        // Request backup immediately without filling out any setup form!
        panel.request_backup();
        let (_, actions) = panel.poll();
        assert!(matches!(
            actions.as_slice(),
            [SyncHostAction::SaveAllThen(PendingSyncOp::Backup)]
        ));
        panel.proceed(PendingSyncOp::Backup);
        wait_until_idle(&mut panel);
        assert_eq!(panel.snapshots().len(), 1);
        let snap_id = panel.snapshots()[0].id.clone();

        // Corrupt note locally and restore from snapshot!
        std::fs::write(ws.join("hello.md"), "# Corrupted\n").unwrap();
        panel.proceed(PendingSyncOp::Restore(snap_id));
        let restore_actions = wait_until_idle(&mut panel);
        assert!(
            restore_actions
                .iter()
                .any(|a| matches!(a, SyncHostAction::ReconcileOpenDocs))
        );
        assert_eq!(
            std::fs::read_to_string(ws.join("hello.md")).unwrap(),
            "# Hello Sync\n\nOriginal copy.\n"
        );

        // Run GC cleanly.
        panel.request_gc();
        wait_until_idle(&mut panel);
        assert!(panel.last_gc.is_some());
    }
}
