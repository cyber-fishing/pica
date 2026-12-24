use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use pica_sync::{
    BackendConfig, BackupReport, DEFAULT_AUTO_BACKUP_INTERVAL_MINS, GcReport,
    KeyringSyncCredentials, MemorySyncCredentials, RestoreReport, SnapshotSummary,
    SyncCredentialStore, SyncRepoConfig, SyncReport,
};
use rune::{TextEdit, Waker};

use crate::async_slot::TaskSlot;
use crate::i18n::text as tr_text;
use crate::ui_kit::format_bytes;

use super::ops::{
    default_local_config_for, load_snapshot_summaries_blocking, run_quiet_auto_backup_blocking,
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

pub(super) enum SyncWorkerResult {
    ConfigLoaded {
        config: Option<SyncRepoConfig>,
        error: Option<String>,
    },
    Loaded {
        config: Option<SyncRepoConfig>,
        snapshots: Vec<SnapshotSummary>,
        error: Option<String>,
    },
    Tested(Result<usize, String>),
    BackedUp(Result<(BackupReport, Vec<SnapshotSummary>), String>),
    AutoBackedUp(Option<(BackupReport, Option<Vec<SnapshotSummary>>)>),
    Synced(Result<(SyncReport, Vec<SnapshotSummary>), String>),
    Restored(Result<RestoreReport, String>),
    GarbageCollected(Result<(GcReport, Vec<SnapshotSummary>), String>),
}

/// Per-window state for the native Rune Backup & Sync settings card.
pub(crate) struct SyncPanelState {
    pub(super) workspace_root: PathBuf,
    pub(super) isolated: bool,
    pub(super) credentials: Arc<dyn SyncCredentialStore>,
    pub(super) visible: bool,
    pub(super) config_loaded: bool,
    pub(super) snapshots_loaded: bool,
    pub(super) config: Option<SyncRepoConfig>,
    pub(super) snapshots: Vec<SnapshotSummary>,
    pub(super) last_backup: Option<BackupReport>,
    pub(super) last_sync: Option<SyncReport>,
    pub(super) last_gc: Option<GcReport>,
    pub(super) editing_config: bool,
    pub(super) confirm_restore_id: Option<String>,

    // Target configuration form inputs.
    pub(super) backend_choice: BackendChoice,
    pub(super) s3_endpoint: TextEdit,
    pub(super) s3_bucket: TextEdit,
    pub(super) s3_region: TextEdit,
    pub(super) s3_prefix: TextEdit,
    pub(super) s3_access_key: TextEdit,
    pub(super) s3_secret_key: TextEdit,
    pub(super) s3_path_style: bool,
    pub(super) webdav_url: TextEdit,
    pub(super) webdav_user: TextEdit,
    pub(super) webdav_password: TextEdit,
    pub(super) local_path: TextEdit,
    pub(super) auto_backup_enabled: bool,
    pub(super) auto_backup_interval_mins: u32,
    pub(super) last_auto_backup_at: Option<Instant>,

    // Worker plumbing & feedback.
    pub(super) busy: Option<SyncOpKind>,
    pub(super) task: TaskSlot<SyncWorkerResult>,
    pub(super) notice: Option<(bool, String)>,
    pub(super) pending_actions: Vec<SyncHostAction>,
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
            visible: false,
            config_loaded: false,
            snapshots_loaded: false,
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
            task: TaskSlot::new(),
            notice: None,
            pending_actions: Vec::new(),
        }
    }

    /// Computes the default local Documents backup configuration for this workspace.
    pub(super) fn default_local_config(&self) -> SyncRepoConfig {
        default_local_config_for(&self.workspace_root, self.isolated)
    }

    /// Installs the Rune [`Waker`] used by worker threads to wake the UI loop.
    pub(crate) fn install_waker(&mut self, waker: Waker) {
        self.task.install_waker(waker);
    }

    pub(super) fn spawn_worker(
        &mut self,
        op: SyncOpKind,
        name: &'static str,
        work: impl FnOnce() -> SyncWorkerResult + Send + 'static,
    ) {
        self.busy = Some(op);
        if !self.task.spawn(name, work) {
            self.busy = None;
        }
    }

    /// Updates sidebar visibility; triggers a lazy background refresh on first open.
    pub(crate) fn set_visible(&mut self, visible: bool) {
        let newly_visible = visible && !self.visible;
        self.visible = visible;
        if newly_visible && !self.snapshots_loaded && self.busy.is_none() {
            self.refresh();
        }
    }

    /// True while a background backup, sync, restore, test, or GC job is running.
    #[must_use]
    pub(crate) fn is_running(&self) -> bool {
        self.busy.is_some()
    }

    /// Returns the number of cached snapshot summaries currently retained in RAM.
    #[must_use]
    pub(crate) fn cached_snapshot_count(&self) -> usize {
        self.snapshots.len()
    }

    /// Returns the estimated heap bytes retained by cached snapshot summaries.
    #[must_use]
    pub(crate) fn cached_snapshot_bytes(&self) -> usize {
        let vec_buf = self
            .snapshots
            .capacity()
            .saturating_mul(std::mem::size_of::<SnapshotSummary>());
        let string_heap = self.snapshots.iter().fold(0_usize, |acc, s| {
            acc.saturating_add(s.id.capacity())
                .saturating_add(s.device.capacity())
                .saturating_add(s.note.capacity())
                .saturating_add(s.parent_id.as_ref().map_or(0, String::capacity))
        });
        vec_buf.saturating_add(string_heap)
    }

    /// Releases cached snapshot summaries when the Backup settings card is closed and idle.
    pub(crate) fn trim_idle_capacity(&mut self) {
        if !self.visible && self.busy.is_none() && self.snapshots.capacity() > 0 {
            self.snapshots.clear();
            self.snapshots.shrink_to_fit();
            self.snapshots_loaded = false;
        }
    }

    /// Returns the currently loaded repository configuration, if any.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn config(&self) -> Option<&SyncRepoConfig> {
        self.config.as_ref()
    }

    /// Returns cached remote snapshot summaries (newest first).
    #[cfg(test)]
    #[must_use]
    pub(crate) fn snapshots(&self) -> &[SnapshotSummary] {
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
        if !self.config_loaded {
            self.load_config_only();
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
        let refresh_summaries = self.visible || self.snapshots_loaded;
        self.spawn_worker(SyncOpKind::Backup, "pica-sync-auto-backup", move || {
            let outcome =
                run_quiet_auto_backup_blocking(&root, &cfg, creds.as_ref(), refresh_summaries);
            SyncWorkerResult::AutoBackedUp(outcome)
        });
    }

    /// Next scheduled quiet auto-backup deadline for `tx.wake_at(...)` (#551).
    #[must_use]
    pub(crate) fn next_auto_backup_deadline(&self, allow_background: bool) -> Option<Instant> {
        if !allow_background || self.busy.is_some() || !self.config_loaded {
            return None;
        }
        let cfg = self.config.as_ref()?;
        if !cfg.auto_backup_on_save {
            return None;
        }
        let interval = Duration::from_secs(u64::from(cfg.auto_backup_interval_mins.max(5)) * 60);
        Some(self.last_auto_backup_at? + interval)
    }

    /// Reads only `.pica-sync.toml` off the main thread without opening the backup backend
    /// or deserializing any snapshot manifests.
    pub(crate) fn load_config_only(&mut self) {
        if self.busy.is_some() {
            return;
        }
        self.config_loaded = true;
        let root = self.workspace_root.clone();
        let default_cfg = self.default_local_config();
        self.spawn_worker(SyncOpKind::Refresh, "pica-sync-config", move || {
            match SyncRepoConfig::load_from_workspace(&root) {
                Ok(loaded) => SyncWorkerResult::ConfigLoaded {
                    config: Some(loaded.unwrap_or(default_cfg)),
                    error: None,
                },
                Err(err) => SyncWorkerResult::ConfigLoaded {
                    config: Some(default_cfg),
                    error: Some(err.to_string()),
                },
            }
        });
    }

    /// Cancels tracking of the current operation from the Task Center.
    pub(crate) fn cancel_running(&mut self) {
        self.busy = None;
        self.task.cancel();
    }

    /// Re-reads `.pica-sync.toml` (or falls back to the default local Documents
    /// backup directory) and loads lightweight snapshot summaries off the main thread
    /// without creating folders on disk until the user triggers a backup.
    pub(crate) fn refresh(&mut self) {
        if self.busy.is_some() {
            return;
        }
        self.config_loaded = true;
        self.snapshots_loaded = true;
        let root = self.workspace_root.clone();
        let default_cfg = self.default_local_config();
        let creds = Arc::clone(&self.credentials);
        self.spawn_worker(SyncOpKind::Refresh, "pica-sync-refresh", move || {
            match SyncRepoConfig::load_from_workspace(&root) {
                Ok(loaded) => {
                    let cfg = loaded.unwrap_or(default_cfg);
                    match load_snapshot_summaries_blocking(&root, &cfg, creds.as_ref()) {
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
            }
        });
    }

    /// Polls background worker completions, returning `(state_changed, host_actions)`.
    pub(crate) fn poll(&mut self) -> (bool, Vec<SyncHostAction>) {
        let mut changed = false;
        if let Some(result) = self.task.poll() {
            self.busy = None;
            self.apply_worker_result(result);
            changed = true;
        }
        let actions = std::mem::take(&mut self.pending_actions);
        if !actions.is_empty() {
            changed = true;
        }
        (changed, actions)
    }

    fn apply_worker_result(&mut self, result: SyncWorkerResult) {
        match result {
            SyncWorkerResult::ConfigLoaded { config, error } => {
                if let Some(cfg) = &config {
                    self.populate_form_from_config(cfg);
                    self.editing_config = false;
                } else {
                    self.editing_config = true;
                }
                self.config = config;
                self.notice = error.map(|e| (true, e));
                if self.visible && !self.snapshots_loaded {
                    self.refresh();
                }
            }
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
                self.snapshots_loaded = true;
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
                self.snapshots_loaded = true;
                self.last_auto_backup_at = Some(Instant::now());
                self.notice = Some((false, msg.clone()));
                self.pending_actions.push(SyncHostAction::Toast {
                    is_error: false,
                    message: msg,
                });
            }
            SyncWorkerResult::AutoBackedUp(Some((report, maybe_snapshots))) => {
                self.last_backup = Some(report);
                if let Some(snapshots) = maybe_snapshots {
                    self.snapshots = snapshots;
                    self.snapshots_loaded = true;
                }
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
                self.snapshots_loaded = true;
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
                self.snapshots_loaded = true;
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
}
