use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Local};
use pica_sync::{
    BackendConfig, BackupReport, CONFIG_FILE_NAME, ConflictPolicy, GcReport, RepoSecrets,
    RestoreReport, SecretSlot, SnapshotSummary, SyncCredentialStore, SyncEngine, SyncRepoConfig,
    SyncReport, open_backend, sha256_hex,
};
use rune::TextEdit;
use secrecy::SecretString;

use crate::i18n::tr;

use super::state::{
    BackendChoice, PendingSyncOp, SyncHostAction, SyncOpKind, SyncPanelState, SyncWorkerResult,
};

impl SyncPanelState {
    pub(super) fn populate_form_from_config(&mut self, cfg: &SyncRepoConfig) {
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
        self.notice = None;
        let root = self.workspace_root.clone();
        let creds = Arc::clone(&self.credentials);
        self.spawn_worker(SyncOpKind::TestConnection, "pica-sync-test", move || {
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
                let count = engine.count_snapshots().map_err(|e| e.to_string())?;
                Ok(count)
            })();
            SyncWorkerResult::Tested(res)
        });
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
        self.notice = None;
        let root = self.workspace_root.clone();
        let creds = Arc::clone(&self.credentials);
        self.spawn_worker(op_kind, "pica-sync-op", move || match op {
            PendingSyncOp::Backup => {
                let res = (|| -> Result<(BackupReport, Vec<SnapshotSummary>), String> {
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
                    let snaps = engine
                        .list_snapshot_summaries()
                        .map_err(|e| e.to_string())?;
                    Ok((report, snaps))
                })();
                SyncWorkerResult::BackedUp(res)
            }
            PendingSyncOp::Sync => {
                let res = (|| -> Result<(SyncReport, Vec<SnapshotSummary>), String> {
                    let secrets = load_required_secrets(&cfg, creds.as_ref())?;
                    let backend =
                        open_backend(&cfg.backend, &secrets).map_err(|e| e.to_string())?;
                    let engine = SyncEngine::open(&root, &cfg, backend.as_ref(), &secrets)
                        .map_err(|e| e.to_string())?;
                    let report = engine
                        .sync(ConflictPolicy::KeepBoth, "Desktop sync", |_| {})
                        .map_err(|e| e.to_string())?;
                    let snaps = engine
                        .list_snapshot_summaries()
                        .map_err(|e| e.to_string())?;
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
        });
    }

    /// Runs remote garbage collection to prune old snapshots & unreferenced blobs.
    pub(crate) fn request_gc(&mut self) {
        let Some(cfg) = self.config.clone() else {
            return;
        };
        if self.busy.is_some() {
            return;
        }
        self.notice = None;
        let root = self.workspace_root.clone();
        let creds = Arc::clone(&self.credentials);
        self.spawn_worker(SyncOpKind::Gc, "pica-sync-gc", move || {
            let res = (|| -> Result<(GcReport, Vec<SnapshotSummary>), String> {
                let secrets = load_required_secrets(&cfg, creds.as_ref())?;
                let backend = open_backend(&cfg.backend, &secrets).map_err(|e| e.to_string())?;
                let engine = SyncEngine::open(&root, &cfg, backend.as_ref(), &secrets)
                    .map_err(|e| e.to_string())?;
                let report = engine
                    .garbage_collect(cfg.keep_snapshots)
                    .map_err(|e| e.to_string())?;
                let snaps = engine
                    .list_snapshot_summaries()
                    .map_err(|e| e.to_string())?;
                Ok((report, snaps))
            })();
            SyncWorkerResult::GarbageCollected(res)
        });
    }
}

/// Queries only the OS Keychain slots actually needed by `cfg` so unencrypted
/// local-folder backups never touch platform keyring services.
pub(super) fn load_required_secrets(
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

pub(super) fn default_local_config_for(workspace_root: &Path, isolated: bool) -> SyncRepoConfig {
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

pub(super) fn load_snapshot_summaries_blocking(
    root: &Path,
    cfg: &SyncRepoConfig,
    creds: &dyn SyncCredentialStore,
) -> Result<Vec<SnapshotSummary>, String> {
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
    engine.list_snapshot_summaries().map_err(|e| e.to_string())
}

pub(super) fn run_quiet_auto_backup_blocking(
    root: &Path,
    cfg: &SyncRepoConfig,
    creds: &dyn SyncCredentialStore,
    refresh_summaries: bool,
) -> Option<(BackupReport, Option<Vec<SnapshotSummary>>)> {
    let secrets = load_required_secrets(cfg, creds).ok()?;
    let backend = open_backend(&cfg.backend, &secrets).ok()?;
    let engine = SyncEngine::open(root, cfg, backend.as_ref(), &secrets).ok()?;
    let report = engine.backup("Auto backup", |_| {}).ok()?;
    if report.unchanged {
        return None;
    }
    let snapshots = refresh_summaries.then(|| engine.list_snapshot_summaries().unwrap_or_default());
    Some((report, snapshots))
}

pub(super) fn format_timestamp(secs: u64) -> String {
    DateTime::from_timestamp(secs as i64, 0)
        .map(|utc| {
            utc.with_timezone(&Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|| secs.to_string())
}
