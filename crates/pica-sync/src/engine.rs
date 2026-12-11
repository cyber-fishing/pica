//! Core content-addressed backup, 3-way multi-device sync, snapshot restore,
//! and garbage collection engine.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::backend::{SyncBackend, validate_workspace_rel_path};
use crate::credentials::RepoSecrets;
use crate::crypto::{EncryptionKey, sha256_hex};
use crate::error::{SyncError, SyncResult};
use crate::model::{
    BackupPlan, BackupReport, ConflictPolicy, EntryKind, GcPlan, GcReport, RepoHeader,
    RestoreFileAction, RestoreFilePlan, RestorePlan, RestoreReport, SnapshotEntry,
    SnapshotManifest, SyncConflict, SyncPlan, SyncProgress, SyncRepoConfig, SyncReport,
};

const REPO_HEADER_KEY: &str = "repo.json";
const SNAPSHOTS_PREFIX: &str = "snapshots/";
const BLOBS_PREFIX: &str = "blobs/";
const CURSORS_PREFIX: &str = "cursors/";
/// Retain device sync baseline cursors updated within the past 90 days during GC.
const ACTIVE_CURSOR_MAX_AGE_SECS: u64 = 90 * 24 * 60 * 60;

/// Local cache of `(rel_path -> (size, mtime_secs, mtime_nanos, sha256))` stored in
/// Pica's OS application data directory (`sync-cache/<workspace-hash>/`) so
/// re-scanning thousands of images takes ms without cluttering the notes folder.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct LocalHashIndex {
    entries: BTreeMap<String, CachedHash>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct CachedHash {
    bytes: u64,
    modified_secs: u64,
    #[serde(default)]
    modified_nanos: u32,
    sha256: String,
}

/// Local sync state (last synced snapshot baseline + known uploaded blobs) stored
/// in Pica's OS application data directory (`sync-cache/<workspace-hash>/`).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct LocalSyncState {
    repo_id: String,
    #[serde(default)]
    device_id: String,
    baseline_snapshot_id: Option<String>,
    known_remote_blobs: BTreeSet<String>,
}

/// Remote per-device baseline cursor stored at `cursors/<device-id>.json` so
/// multi-device garbage collection never prunes an active peer's 3-way merge baseline.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct DeviceCursor {
    device_id: String,
    baseline_snapshot_id: String,
    updated_at_secs: u64,
}

/// High-level content-addressed backup & sync engine operating on one workspace.
pub struct SyncEngine<'a> {
    workspace_root: &'a Path,
    config: &'a SyncRepoConfig,
    backend: &'a dyn SyncBackend,
    crypto: Option<EncryptionKey>,
}

impl<'a> SyncEngine<'a> {
    /// Opens (and initializes `repo.json` on first use) a backup repository for `workspace_root`.
    pub fn open(
        workspace_root: &'a Path,
        config: &'a SyncRepoConfig,
        backend: &'a dyn SyncBackend,
        secrets: &RepoSecrets,
    ) -> SyncResult<Self> {
        let header = match backend.get_object(REPO_HEADER_KEY)? {
            Some(bytes) => {
                let h: RepoHeader = serde_json::from_slice(&bytes)
                    .map_err(|e| SyncError::Format(format!("parse repo.json: {e}")))?;
                if h.encrypted != config.encrypted {
                    return Err(SyncError::InvalidConfig(format!(
                        "encryption mismatch: remote repo encrypted={}, local config encrypted={}",
                        h.encrypted, config.encrypted
                    )));
                }
                h
            }
            None => {
                let salt = if config.encrypted {
                    Some(EncryptionKey::generate_salt_hex()?)
                } else {
                    None
                };
                let h = RepoHeader {
                    version: 1,
                    repo_id: config.repo_id.clone(),
                    encrypted: config.encrypted,
                    kdf_salt_hex: salt,
                    created_at_secs: now_unix_secs(),
                };
                let encoded = serde_json::to_vec_pretty(&h)
                    .map_err(|e| SyncError::Format(format!("serialize repo.json: {e}")))?;
                backend.put_object(REPO_HEADER_KEY, &encoded)?;
                h
            }
        };

        let crypto = if header.encrypted {
            let pass = secrets.e2ee_passphrase.as_ref().ok_or_else(|| {
                SyncError::MissingCredential(
                    "repository is encrypted: E2EE passphrase is required".into(),
                )
            })?;
            let salt = header.kdf_salt_hex.as_deref().ok_or_else(|| {
                SyncError::Crypto("encrypted repo.json missing kdf_salt_hex".into())
            })?;
            Some(EncryptionKey::derive(pass, salt)?)
        } else {
            None
        };

        Ok(Self {
            workspace_root,
            config,
            backend,
            crypto,
        })
    }

    /// Opens a backup repository in read-only mode without writing `repo.json`
    /// if the remote repository has not been initialized yet.
    pub fn open_readonly(
        workspace_root: &'a Path,
        config: &'a SyncRepoConfig,
        backend: &'a dyn SyncBackend,
        secrets: &RepoSecrets,
    ) -> SyncResult<Self> {
        let crypto = match backend.get_object(REPO_HEADER_KEY)? {
            Some(bytes) => {
                let header: RepoHeader = serde_json::from_slice(&bytes)
                    .map_err(|e| SyncError::Format(format!("parse repo.json: {e}")))?;
                if header.encrypted != config.encrypted {
                    return Err(SyncError::InvalidConfig(format!(
                        "encryption mismatch: remote repo encrypted={}, local config encrypted={}",
                        header.encrypted, config.encrypted
                    )));
                }
                if header.encrypted {
                    let pass = secrets.e2ee_passphrase.as_ref().ok_or_else(|| {
                        SyncError::MissingCredential(
                            "repository is encrypted: E2EE passphrase is required".into(),
                        )
                    })?;
                    let salt = header.kdf_salt_hex.as_deref().ok_or_else(|| {
                        SyncError::Crypto("encrypted repo.json missing kdf_salt_hex".into())
                    })?;
                    Some(EncryptionKey::derive(pass, salt)?)
                } else {
                    None
                }
            }
            None => {
                if config.encrypted && secrets.e2ee_passphrase.is_none() {
                    return Err(SyncError::MissingCredential(
                        "repository is encrypted: E2EE passphrase is required".into(),
                    ));
                }
                None
            }
        };

        Ok(Self {
            workspace_root,
            config,
            backend,
            crypto,
        })
    }

    /// Computes a dry-run backup plan without writing local cache, remote blobs,
    /// or snapshot manifests.
    pub fn plan_backup(&self) -> SyncResult<BackupPlan> {
        let entries = self.scan_local_entries_inner(&mut |_| {}, false)?;
        let state = self.load_local_state_readonly();
        let snapshots = self.list_snapshots()?;
        let latest = snapshots.first();

        if let Some(prev) = latest
            && entries_match_content(&prev.entries, &entries)
        {
            let total_bytes: u64 = entries.iter().map(|e| e.bytes).sum();
            let unique_blobs = entries
                .iter()
                .map(|e| e.sha256.as_str())
                .collect::<BTreeSet<_>>()
                .len();
            return Ok(BackupPlan {
                latest_snapshot_id: Some(prev.id.clone()),
                unchanged: true,
                would_create_snapshot: false,
                total_files: entries.len(),
                blobs_to_upload: 0,
                deduped_blobs: unique_blobs,
                bytes_to_upload: 0,
                deduped_bytes: total_bytes,
                files_to_upload: Vec::new(),
            });
        }

        let mut unique_map: BTreeMap<String, (Vec<String>, u64)> = BTreeMap::new();
        for entry in &entries {
            unique_map
                .entry(entry.sha256.clone())
                .and_modify(|(paths, _)| paths.push(entry.path.clone()))
                .or_insert_with(|| (vec![entry.path.clone()], entry.bytes));
        }

        let mut blobs_to_upload = 0_usize;
        let mut deduped_blobs = 0_usize;
        let mut bytes_to_upload = 0_u64;
        let mut deduped_bytes = 0_u64;
        let mut files_to_upload = Vec::new();

        for (sha, (paths, entry_bytes)) in &unique_map {
            let blob_key = blob_object_key(sha);
            let exists = state.known_remote_blobs.contains(sha.as_str())
                || self.backend.head_object(&blob_key)?;
            if exists {
                deduped_blobs += 1;
                deduped_bytes = deduped_bytes.saturating_add(*entry_bytes);
            } else {
                blobs_to_upload += 1;
                bytes_to_upload = bytes_to_upload.saturating_add(*entry_bytes);
                files_to_upload.extend(paths.iter().cloned());
            }
        }
        files_to_upload.sort();

        Ok(BackupPlan {
            latest_snapshot_id: latest.map(|s| s.id.clone()),
            unchanged: false,
            would_create_snapshot: true,
            total_files: entries.len(),
            blobs_to_upload,
            deduped_blobs,
            bytes_to_upload,
            deduped_bytes,
            files_to_upload,
        })
    }

    /// Runs an incremental content-addressed backup of `workspace_root`.
    ///
    /// Every image, video, PDF, and note is hashed by SHA-256 and uploaded only
    /// if its content blob does not already exist in the repository.
    pub fn backup(
        &self,
        note: &str,
        mut on_progress: impl FnMut(SyncProgress),
    ) -> SyncResult<BackupReport> {
        let mut entries = self.scan_local_entries(&mut on_progress)?;
        let mut state = self.load_local_state();
        let snapshots = self.list_snapshots()?;
        let latest = snapshots.first();

        if let Some(prev) = latest
            && entries_match_content(&prev.entries, &entries)
        {
            state.baseline_snapshot_id = Some(prev.id.clone());
            self.save_local_state(&state);
            let total_bytes: u64 = entries.iter().map(|e| e.bytes).sum();
            let unique_blobs = entries
                .iter()
                .map(|e| e.sha256.as_str())
                .collect::<BTreeSet<_>>()
                .len();
            return Ok(BackupReport {
                snapshot_id: prev.id.clone(),
                unchanged: true,
                total_files: entries.len(),
                uploaded_blobs: 0,
                deduped_blobs: unique_blobs,
                uploaded_bytes: 0,
                deduped_bytes: total_bytes,
            });
        }

        // Deduplicate by SHA-256 before uploading so identical images upload ONCE.
        let mut unique_map: BTreeMap<String, (String, u64)> = BTreeMap::new();
        for entry in &entries {
            unique_map
                .entry(entry.sha256.clone())
                .or_insert_with(|| (entry.path.clone(), entry.bytes));
        }

        let total_unique = unique_map.len();
        let mut uploaded_blobs = 0_usize;
        let mut deduped_blobs = 0_usize;
        let mut uploaded_bytes = 0_u64;
        let mut deduped_bytes = 0_u64;
        let mut rel_hash_overrides: BTreeMap<String, (String, u64)> = BTreeMap::new();

        for (idx, (sha, (entry_path, entry_bytes))) in unique_map.iter().enumerate() {
            on_progress(SyncProgress {
                completed: idx,
                total: total_unique,
                phase: "Uploading deduplicated blobs".into(),
            });
            let blob_key = blob_object_key(sha);
            let exists = if state.known_remote_blobs.contains(sha.as_str()) {
                true
            } else if self.backend.head_object(&blob_key)? {
                state.known_remote_blobs.insert(sha.clone());
                true
            } else {
                false
            };

            if exists {
                deduped_blobs += 1;
                deduped_bytes = deduped_bytes.saturating_add(*entry_bytes);
            } else {
                let full_path = validate_workspace_rel_path(self.workspace_root, entry_path)?;
                let raw = fs::read(&full_path).map_err(|e| SyncError::io(&full_path, e))?;
                // Re-verify SHA-256 on the exact uploaded bytes so an external write
                // between scan and upload can never poison a content-addressed blob key!
                let actual_sha = sha256_hex(&raw);
                let actual_bytes = raw.len() as u64;
                let actual_key = blob_object_key(&actual_sha);
                if actual_sha != *sha {
                    rel_hash_overrides
                        .insert(entry_path.clone(), (actual_sha.clone(), actual_bytes));
                }
                let already_there = state.known_remote_blobs.contains(&actual_sha)
                    || (actual_sha != *sha && self.backend.head_object(&actual_key)?);
                if already_there {
                    state.known_remote_blobs.insert(actual_sha);
                    deduped_blobs += 1;
                    deduped_bytes = deduped_bytes.saturating_add(actual_bytes);
                } else {
                    self.put_encrypted_or_plain(&actual_key, &raw)?;
                    state.known_remote_blobs.insert(actual_sha);
                    uploaded_blobs += 1;
                    uploaded_bytes = uploaded_bytes.saturating_add(actual_bytes);
                }
            }
        }

        if !rel_hash_overrides.is_empty() {
            for entry in &mut entries {
                if let Some((new_sha, new_bytes)) = rel_hash_overrides.get(&entry.path) {
                    entry.sha256.clone_from(new_sha);
                    entry.bytes = *new_bytes;
                }
            }
        }

        let parent_id = latest.map(|s| s.id.clone());
        let manifest = build_snapshot_manifest(entries, parent_id, note);
        let snap_key = snapshot_object_key(&manifest.id);
        let manifest_json = serde_json::to_vec(&manifest)
            .map_err(|e| SyncError::Format(format!("serialize snapshot: {e}")))?;
        self.put_encrypted_or_plain(&snap_key, &manifest_json)?;

        state.baseline_snapshot_id = Some(manifest.id.clone());
        self.save_local_state(&state);
        on_progress(SyncProgress {
            completed: total_unique,
            total: total_unique,
            phase: "Backup complete".into(),
        });

        Ok(BackupReport {
            snapshot_id: manifest.id,
            unchanged: false,
            total_files: manifest.entries.len(),
            uploaded_blobs,
            deduped_blobs,
            uploaded_bytes,
            deduped_bytes,
        })
    }

    /// Lists every snapshot in the repository sorted newest-first.
    pub fn list_snapshots(&self) -> SyncResult<Vec<SnapshotManifest>> {
        let keys = self.backend.list_prefix(SNAPSHOTS_PREFIX)?;
        let mut out = Vec::with_capacity(keys.len());
        for key in keys {
            if !key.ends_with(".json") {
                continue;
            }
            if let Some(manifest) = self.read_snapshot_by_key(&key)? {
                out.push(manifest);
            }
        }
        out.sort_by(|a, b| {
            let a_ms = if a.created_at_ms > 0 {
                a.created_at_ms
            } else {
                a.created_at_secs.saturating_mul(1000)
            };
            let b_ms = if b.created_at_ms > 0 {
                b.created_at_ms
            } else {
                b.created_at_secs.saturating_mul(1000)
            };
            b_ms.cmp(&a_ms).then_with(|| b.id.cmp(&a.id))
        });
        Ok(out)
    }

    /// Loads one snapshot manifest by ID.
    pub fn get_snapshot(&self, snapshot_id: &str) -> SyncResult<SnapshotManifest> {
        let key = snapshot_object_key(snapshot_id);
        self.read_snapshot_by_key(&key)?
            .ok_or_else(|| SyncError::NotFound(format!("snapshot {snapshot_id}")))
    }

    /// Computes a 3-way sync plan comparing local workspace, last synced baseline,
    /// and the latest remote snapshot without mutating disk or remote storage.
    pub fn plan_sync(&self) -> SyncResult<SyncPlan> {
        let local_list = self.scan_local_entries_inner(&mut |_| {}, false)?;
        let state = self.load_local_state_readonly();
        let snapshots = self.list_snapshots()?;
        let remote_latest = snapshots.first();
        let baseline = state
            .baseline_snapshot_id
            .as_deref()
            .and_then(|id| snapshots.iter().find(|s| s.id == id));

        let local_map: BTreeMap<&str, &SnapshotEntry> =
            local_list.iter().map(|e| (e.path.as_str(), e)).collect();
        let base_map: BTreeMap<&str, &SnapshotEntry> = baseline
            .map(|b| b.entries.iter().map(|e| (e.path.as_str(), e)).collect())
            .unwrap_or_default();
        let remote_map: BTreeMap<&str, &SnapshotEntry> = remote_latest
            .map(|r| r.entries.iter().map(|e| (e.path.as_str(), e)).collect())
            .unwrap_or_default();

        let mut all_paths = BTreeSet::new();
        all_paths.extend(local_map.keys().copied());
        all_paths.extend(base_map.keys().copied());
        all_paths.extend(remote_map.keys().copied());

        let mut plan = SyncPlan {
            baseline_snapshot_id: baseline.map(|b| b.id.clone()),
            remote_snapshot_id: remote_latest.map(|r| r.id.clone()),
            ..SyncPlan::default()
        };

        for path in all_paths {
            let l = local_map.get(path).copied();
            let b = base_map.get(path).copied();
            let r = remote_map.get(path).copied();
            let l_sha = l.map(|e| e.sha256.as_str());
            let b_sha = b.map(|e| e.sha256.as_str());
            let r_sha = r.map(|e| e.sha256.as_str());

            if l_sha == r_sha {
                continue;
            }
            match (l, b, r) {
                // Only local changed (remote matches baseline)
                (Some(le), None, None) => plan.local_added.push(le.clone()),
                (Some(le), Some(_), Some(_)) if r_sha == b_sha => {
                    plan.local_modified.push(le.clone());
                }
                (None, Some(_), Some(_)) if r_sha == b_sha => {
                    plan.local_deleted.push(path.to_owned());
                }
                // Only remote changed (local matches baseline)
                (None, None, Some(re)) => plan.remote_added.push(re.clone()),
                (Some(_), Some(_), Some(re)) if l_sha == b_sha => {
                    plan.remote_modified.push(re.clone());
                }
                (Some(_), Some(_), None) if l_sha == b_sha => {
                    plan.remote_deleted.push(path.to_owned());
                }
                // Deleted on one side, modified on the other -> treat surviving version as kept
                (Some(le), Some(_), None) => plan.local_modified.push(le.clone()),
                (None, Some(_), Some(re)) => plan.remote_modified.push(re.clone()),
                // Both sides exist with differing content (divergent edit or both added)
                (Some(le), _, Some(re)) => plan.conflicts.push(SyncConflict {
                    path: path.to_owned(),
                    local: le.clone(),
                    remote: re.clone(),
                }),
                (None, Some(_), None) | (None, None, None) => {}
            }
        }

        Ok(plan)
    }

    /// Executes a 3-way bidirectional sync between `workspace_root` and the remote
    /// repository, resolving divergent edits according to `policy`.
    pub fn sync(
        &self,
        policy: ConflictPolicy,
        note: &str,
        mut on_progress: impl FnMut(SyncProgress),
    ) -> SyncResult<SyncReport> {
        let plan = self.plan_sync()?;
        if plan.is_up_to_date() {
            let mut state = self.load_local_state();
            if plan.remote_snapshot_id.is_some()
                && state.baseline_snapshot_id != plan.remote_snapshot_id
            {
                state
                    .baseline_snapshot_id
                    .clone_from(&plan.remote_snapshot_id);
                self.save_local_state(&state);
            }
            return Ok(SyncReport {
                snapshot_id: plan.remote_snapshot_id,
                downloaded_files: 0,
                deleted_local_files: 0,
                uploaded_blobs: 0,
                uploaded_bytes: 0,
                deduped_bytes: 0,
                conflict_copies: Vec::new(),
            });
        }

        let mut downloaded_files = 0_usize;
        let mut deleted_local_files = 0_usize;
        let mut conflict_copies = Vec::new();

        // 1. Download remote-only additions and modifications.
        let to_download: Vec<&SnapshotEntry> = plan
            .remote_added
            .iter()
            .chain(plan.remote_modified.iter())
            .collect();
        for (i, entry) in to_download.iter().enumerate() {
            on_progress(SyncProgress {
                completed: i,
                total: to_download.len(),
                phase: "Downloading remote files".into(),
            });
            self.materialize_blob_to_path(&entry.sha256, &entry.path)?;
            downloaded_files += 1;
        }

        // 2. Apply remote-only deletions locally.
        for rel in &plan.remote_deleted {
            let full = validate_workspace_rel_path(self.workspace_root, rel)?;
            if full.is_file() {
                fs::remove_file(&full).map_err(|e| SyncError::io(&full, e))?;
                deleted_local_files += 1;
            }
        }

        // 3. Resolve any conflicts per ConflictPolicy.
        let stamp = Utc::now().format("%Y%m%d-%H%M%S").to_string();
        for conflict in &plan.conflicts {
            match policy {
                ConflictPolicy::KeepBoth => {
                    let conflict_path = conflict_copy_path(&conflict.path, &stamp);
                    self.materialize_blob_to_path(&conflict.remote.sha256, &conflict_path)?;
                    downloaded_files += 1;
                    conflict_copies.push(conflict_path);
                }
                ConflictPolicy::KeepLocal => {
                    // Keep local file untouched; backup step below publishes it.
                }
                ConflictPolicy::TakeRemote => {
                    self.materialize_blob_to_path(&conflict.remote.sha256, &conflict.path)?;
                    downloaded_files += 1;
                }
            }
        }

        // 4. If local has changes (or conflict copies / KeepLocal), publish a merged snapshot;
        //    otherwise advance the local baseline to the remote snapshot directly.
        let needs_new_snapshot = plan.local_change_count() > 0
            || !conflict_copies.is_empty()
            || (!plan.conflicts.is_empty() && policy == ConflictPolicy::KeepLocal);

        if needs_new_snapshot {
            let backup = self.backup(note, on_progress)?;
            Ok(SyncReport {
                snapshot_id: Some(backup.snapshot_id),
                downloaded_files,
                deleted_local_files,
                uploaded_blobs: backup.uploaded_blobs,
                uploaded_bytes: backup.uploaded_bytes,
                deduped_bytes: backup.deduped_bytes,
                conflict_copies,
            })
        } else {
            let mut state = self.load_local_state();
            state
                .baseline_snapshot_id
                .clone_from(&plan.remote_snapshot_id);
            self.save_local_state(&state);
            Ok(SyncReport {
                snapshot_id: plan.remote_snapshot_id,
                downloaded_files,
                deleted_local_files,
                uploaded_blobs: 0,
                uploaded_bytes: 0,
                deduped_bytes: 0,
                conflict_copies,
            })
        }
    }

    /// Restores either one file (`only_rel_path = Some(...)`) or every file in `snapshot_id`.
    pub fn restore(
        &self,
        snapshot_id: &str,
        only_rel_path: Option<&str>,
        mut on_progress: impl FnMut(SyncProgress),
    ) -> SyncResult<RestoreReport> {
        let manifest = self.get_snapshot(snapshot_id)?;
        let targets: Vec<&SnapshotEntry> = match only_rel_path {
            Some(wanted) => {
                let norm = wanted.trim_start_matches('/');
                let found = manifest
                    .entries
                    .iter()
                    .find(|e| e.path == norm)
                    .ok_or_else(|| {
                        SyncError::NotFound(format!("file '{norm}' in snapshot {snapshot_id}"))
                    })?;
                vec![found]
            }
            None => manifest.entries.iter().collect(),
        };

        let mut restored_bytes = 0_u64;
        for (idx, entry) in targets.iter().enumerate() {
            on_progress(SyncProgress {
                completed: idx,
                total: targets.len(),
                phase: "Restoring files".into(),
            });
            let written = self.materialize_blob_to_path(&entry.sha256, &entry.path)?;
            restored_bytes = restored_bytes.saturating_add(written);
        }
        if only_rel_path.is_none() {
            let mut state = self.load_local_state();
            state.baseline_snapshot_id = Some(manifest.id.clone());
            self.save_local_state(&state);
        }
        on_progress(SyncProgress {
            completed: targets.len(),
            total: targets.len(),
            phase: "Restore complete".into(),
        });

        Ok(RestoreReport {
            snapshot_id: manifest.id,
            restored_files: targets.len(),
            restored_bytes,
        })
    }

    /// Computes a dry-run restore plan identifying which files would be created,
    /// overwritten, or left unchanged on disk (zero mutation).
    pub fn plan_restore(
        &self,
        snapshot_id: &str,
        only_rel_path: Option<&str>,
    ) -> SyncResult<RestorePlan> {
        let manifest = self.get_snapshot(snapshot_id)?;
        let targets: Vec<&SnapshotEntry> = match only_rel_path {
            Some(wanted) => {
                let norm = wanted.trim_start_matches('/');
                let found = manifest
                    .entries
                    .iter()
                    .find(|e| e.path == norm)
                    .ok_or_else(|| {
                        SyncError::NotFound(format!("file '{norm}' in snapshot {snapshot_id}"))
                    })?;
                vec![found]
            }
            None => manifest.entries.iter().collect(),
        };

        let mut total_bytes = 0_u64;
        let mut files_to_create = Vec::new();
        let mut files_to_overwrite = Vec::new();
        let mut unchanged_files = Vec::new();
        let mut files = Vec::with_capacity(targets.len());

        for entry in targets {
            let target = validate_workspace_rel_path(self.workspace_root, &entry.path)?;
            let action = match fs::read(&target) {
                Ok(existing) => {
                    if sha256_hex(&existing) == entry.sha256 {
                        RestoreFileAction::Unchanged
                    } else {
                        RestoreFileAction::Overwrite
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => RestoreFileAction::Create,
                Err(err) => return Err(SyncError::io(&target, err)),
            };
            match action {
                RestoreFileAction::Create => files_to_create.push(entry.path.clone()),
                RestoreFileAction::Overwrite => files_to_overwrite.push(entry.path.clone()),
                RestoreFileAction::Unchanged => unchanged_files.push(entry.path.clone()),
            }
            total_bytes = total_bytes.saturating_add(entry.bytes);
            files.push(RestoreFilePlan {
                path: entry.path.clone(),
                bytes: entry.bytes,
                action,
            });
        }

        Ok(RestorePlan {
            snapshot_id: manifest.id,
            total_files: files.len(),
            total_bytes,
            files_to_create,
            files_to_overwrite,
            unchanged_files,
            files,
        })
    }

    /// Reads the raw plaintext bytes of a single file inside `snapshot_id` without
    /// modifying disk (ideal for previewing historical Markdown diffs in the UI).
    pub fn read_file_from_snapshot(
        &self,
        snapshot_id: &str,
        rel_path: &str,
    ) -> SyncResult<Vec<u8>> {
        let manifest = self.get_snapshot(snapshot_id)?;
        let norm = rel_path.trim_start_matches('/');
        let entry = manifest
            .entries
            .iter()
            .find(|e| e.path == norm)
            .ok_or_else(|| {
                SyncError::NotFound(format!("file '{norm}' in snapshot {snapshot_id}"))
            })?;
        self.fetch_blob(&entry.sha256)
    }

    /// Retains the newest `keep_last` snapshots (minimum 1), PLUS any active device's
    /// 3-way sync baseline snapshot, and deletes all older snapshots plus any
    /// unreferenced image/video/document blobs using metadata sizes (zero downloads).
    pub fn garbage_collect(&self, keep_last: usize) -> SyncResult<GcReport> {
        let keep = keep_last.max(1);
        let snapshots = self.list_snapshots()?;
        if snapshots.is_empty() {
            return Ok(GcReport {
                pruned_snapshots: 0,
                kept_snapshots: 0,
                deleted_blobs: 0,
                reclaimed_bytes: 0,
            });
        }

        let pinned_ids = self.collect_active_peer_baselines();
        let mut kept: Vec<&SnapshotManifest> = Vec::new();
        let mut pruned: Vec<&SnapshotManifest> = Vec::new();
        for (idx, snap) in snapshots.iter().enumerate() {
            if idx < keep || pinned_ids.contains(&snap.id) {
                kept.push(snap);
            } else {
                pruned.push(snap);
            }
        }

        for old in &pruned {
            self.backend.delete_object(&snapshot_object_key(&old.id))?;
        }

        let mut live_hashes: BTreeSet<&str> = BTreeSet::new();
        for snap in &kept {
            for entry in &snap.entries {
                live_hashes.insert(entry.sha256.as_str());
            }
        }

        let all_blobs = self.backend.list_prefix_with_sizes(BLOBS_PREFIX)?;
        let mut deleted_blobs = 0_usize;
        let mut reclaimed_bytes = 0_u64;
        let mut state = self.load_local_state();

        for (key, size) in all_blobs {
            let Some(hash) = key.rsplit('/').next() else {
                continue;
            };
            if !live_hashes.contains(hash) {
                reclaimed_bytes = reclaimed_bytes.saturating_add(size);
                self.backend.delete_object(&key)?;
                state.known_remote_blobs.remove(hash);
                deleted_blobs += 1;
            }
        }
        self.save_local_state_without_cursor(&state);

        Ok(GcReport {
            pruned_snapshots: pruned.len(),
            kept_snapshots: kept.len(),
            deleted_blobs,
            reclaimed_bytes,
        })
    }

    /// Computes a dry-run garbage-collection plan without deleting snapshots,
    /// deleting blobs, or writing local state.
    pub fn plan_garbage_collect(&self, keep_last: usize) -> SyncResult<GcPlan> {
        let keep = keep_last.max(1);
        let snapshots = self.list_snapshots()?;
        if snapshots.is_empty() {
            return Ok(GcPlan {
                keep_snapshots: keep,
                pruned_snapshots: 0,
                pruned_snapshot_ids: Vec::new(),
                kept_snapshots: 0,
                reclaimable_blobs: 0,
                reclaimable_bytes: 0,
            });
        }

        let pinned_ids = self.collect_active_peer_baselines_readonly();
        let mut kept: Vec<&SnapshotManifest> = Vec::new();
        let mut pruned_ids: Vec<String> = Vec::new();
        for (idx, snap) in snapshots.iter().enumerate() {
            if idx < keep || pinned_ids.contains(&snap.id) {
                kept.push(snap);
            } else {
                pruned_ids.push(snap.id.clone());
            }
        }

        let mut live_hashes: BTreeSet<&str> = BTreeSet::new();
        for snap in &kept {
            for entry in &snap.entries {
                live_hashes.insert(entry.sha256.as_str());
            }
        }

        let all_blobs = self.backend.list_prefix_with_sizes(BLOBS_PREFIX)?;
        let mut reclaimable_blobs = 0_usize;
        let mut reclaimable_bytes = 0_u64;
        for (key, size) in all_blobs {
            let Some(hash) = key.rsplit('/').next() else {
                continue;
            };
            if !live_hashes.contains(hash) {
                reclaimable_bytes = reclaimable_bytes.saturating_add(size);
                reclaimable_blobs += 1;
            }
        }

        Ok(GcPlan {
            keep_snapshots: keep,
            pruned_snapshots: pruned_ids.len(),
            pruned_snapshot_ids: pruned_ids,
            kept_snapshots: kept.len(),
            reclaimable_blobs,
            reclaimable_bytes,
        })
    }

    // -------------------------------------------------------------------------
    // Internal helpers
    // -------------------------------------------------------------------------

    fn scan_local_entries(
        &self,
        on_progress: &mut impl FnMut(SyncProgress),
    ) -> SyncResult<Vec<SnapshotEntry>> {
        self.scan_local_entries_inner(on_progress, true)
    }

    fn scan_local_entries_inner(
        &self,
        on_progress: &mut impl FnMut(SyncProgress),
        persist_index: bool,
    ) -> SyncResult<Vec<SnapshotEntry>> {
        let mut index = if persist_index {
            self.load_hash_index()
        } else {
            self.load_hash_index_readonly()
        };
        let mut next_index = LocalHashIndex::default();
        let mut files: Vec<(String, PathBuf, u64, u64, u32)> = Vec::new();
        let mut stack = vec![self.workspace_root.to_path_buf()];

        while let Some(dir) = stack.pop() {
            let Ok(rd) = fs::read_dir(&dir) else {
                continue;
            };
            for entry in rd.flatten() {
                let Ok(ft) = entry.file_type() else {
                    continue;
                };
                if ft.is_symlink() {
                    continue;
                }
                let path = entry.path();
                let name = entry.file_name();
                let name_s = name.to_string_lossy();
                if ft.is_dir() {
                    // Only skip VCS, rebuildable cache, and build directories.
                    // Workspace sidecars (`.pica-meta/`, `.pica-comments/`),
                    // managed media (`.pica-assets/`), and `.pica-glossary/` are
                    // intentionally included in backup and multi-device sync scope.
                    if matches!(
                        name_s.as_ref(),
                        ".git" | ".pica-cache" | "target" | "node_modules"
                    ) {
                        continue;
                    }
                    stack.push(path);
                    continue;
                }
                if !ft.is_file() {
                    continue;
                }
                if matches!(name_s.as_ref(), ".DS_Store" | "Thumbs.db")
                    || name_s.ends_with(".pica-tmp")
                    || (name_s.starts_with(".pica-save-") && name_s.ends_with(".tmp"))
                    || name_s == ".pica-sync.toml.tmp"
                {
                    continue;
                }
                let Ok(rel) = path.strip_prefix(self.workspace_root) else {
                    continue;
                };
                let rel_str = rel
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy())
                    .collect::<Vec<_>>()
                    .join("/");
                if self.is_excluded(&rel_str) {
                    continue;
                }
                let meta = entry.metadata().map_err(|e| SyncError::io(&path, e))?;
                let bytes = meta.len();
                let (modified_secs, modified_nanos) = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map_or((0, 0), |d| (d.as_secs(), d.subsec_nanos()));
                files.push((rel_str, path, bytes, modified_secs, modified_nanos));
            }
        }
        files.sort_by(|a, b| a.0.cmp(&b.0));

        let total = files.len();
        let mut entries = Vec::with_capacity(total);
        for (i, (rel, path, bytes, modified_secs, modified_nanos)) in files.into_iter().enumerate()
        {
            on_progress(SyncProgress {
                completed: i,
                total,
                phase: "Scanning workspace".into(),
            });
            let sha256 = if let Some(cached) = index.entries.remove(&rel)
                && cached.bytes == bytes
                && cached.modified_secs == modified_secs
                && cached.modified_nanos == modified_nanos
            {
                cached.sha256
            } else {
                let data = fs::read(&path).map_err(|e| SyncError::io(&path, e))?;
                sha256_hex(&data)
            };
            next_index.entries.insert(
                rel.clone(),
                CachedHash {
                    bytes,
                    modified_secs,
                    modified_nanos,
                    sha256: sha256.clone(),
                },
            );
            entries.push(SnapshotEntry {
                kind: EntryKind::from_path(&rel),
                path: rel,
                sha256,
                bytes,
                modified_secs,
            });
        }
        if persist_index {
            self.save_hash_index(&next_index);
        }
        Ok(entries)
    }

    fn is_excluded(&self, rel: &str) -> bool {
        self.config.exclude.iter().any(|pat| {
            let p = pat.trim().trim_matches('/');
            if p.is_empty() {
                return false;
            }
            if let Some(ext) = p.strip_prefix("*.") {
                rel.ends_with(&format!(".{ext}"))
            } else {
                rel == p || rel.starts_with(&format!("{p}/"))
            }
        })
    }

    fn put_encrypted_or_plain(&self, key: &str, plain: &[u8]) -> SyncResult<()> {
        if let Some(ref crypto) = self.crypto {
            let sealed = crypto.seal(key.as_bytes(), plain)?;
            self.backend.put_object(key, &sealed)
        } else {
            self.backend.put_object(key, plain)
        }
    }

    fn get_decrypted_or_plain(&self, key: &str) -> SyncResult<Option<Vec<u8>>> {
        let Some(raw) = self.backend.get_object(key)? else {
            return Ok(None);
        };
        if let Some(ref crypto) = self.crypto {
            Ok(Some(crypto.open(key.as_bytes(), &raw)?))
        } else {
            Ok(Some(raw))
        }
    }

    fn read_snapshot_by_key(&self, key: &str) -> SyncResult<Option<SnapshotManifest>> {
        let Some(bytes) = self.get_decrypted_or_plain(key)? else {
            return Ok(None);
        };
        let manifest: SnapshotManifest = serde_json::from_slice(&bytes)
            .map_err(|e| SyncError::Format(format!("parse {key}: {e}")))?;
        Ok(Some(manifest))
    }

    fn fetch_blob(&self, sha256: &str) -> SyncResult<Vec<u8>> {
        let key = blob_object_key(sha256);
        let plain = self
            .get_decrypted_or_plain(&key)?
            .ok_or_else(|| SyncError::NotFound(format!("blob {sha256}")))?;
        let actual = sha256_hex(&plain);
        if actual != sha256 {
            return Err(SyncError::Crypto(format!(
                "blob integrity mismatch: expected {sha256}, got {actual}"
            )));
        }
        Ok(plain)
    }

    fn materialize_blob_to_path(&self, sha256: &str, rel_path: &str) -> SyncResult<u64> {
        static NEXT_MAT_SEQ: AtomicU64 = AtomicU64::new(0);
        let target = validate_workspace_rel_path(self.workspace_root, rel_path)?;
        let bytes = self.fetch_blob(sha256)?;
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|e| SyncError::io(parent, e))?;
        }
        let name = target
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file");
        let seq = NEXT_MAT_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = target.with_file_name(format!(".{name}.{}.{seq}.pica-tmp", std::process::id()));
        let write_res = (|| -> std::io::Result<()> {
            let mut f = fs::File::create(&tmp)?;
            f.write_all(&bytes)?;
            f.sync_all()
        })();
        if let Err(e) = write_res {
            let _ = fs::remove_file(&tmp);
            return Err(SyncError::io(&tmp, e));
        }
        if let Err(e) = fs::rename(&tmp, &target) {
            let _ = fs::remove_file(&tmp);
            return Err(SyncError::io(&target, e));
        }
        Ok(bytes.len() as u64)
    }

    fn cache_dir_candidates(&self) -> (PathBuf, PathBuf) {
        let canon = fs::canonicalize(self.workspace_root)
            .unwrap_or_else(|_| self.workspace_root.to_path_buf());
        let ws_hash = &sha256_hex(canon.to_string_lossy().as_bytes())[..16];
        (
            sync_app_cache_root().join(ws_hash),
            std::env::temp_dir().join("pica-sync-cache").join(ws_hash),
        )
    }

    fn cache_dir(&self) -> PathBuf {
        let (primary, fallback) = self.cache_dir_candidates();
        if fs::create_dir_all(&primary).is_ok() {
            return primary;
        }
        let _ = fs::create_dir_all(&fallback);
        fallback
    }

    fn existing_cache_dir(&self) -> PathBuf {
        let (primary, fallback) = self.cache_dir_candidates();
        if primary.is_dir() {
            primary
        } else if fallback.is_dir() {
            fallback
        } else {
            primary
        }
    }

    fn legacy_cache_dir(&self) -> PathBuf {
        self.workspace_root.join(".pica-cache")
    }

    fn load_hash_index(&self) -> LocalHashIndex {
        self.load_hash_index_from(&self.cache_dir())
    }

    fn load_hash_index_readonly(&self) -> LocalHashIndex {
        self.load_hash_index_from(&self.existing_cache_dir())
    }

    fn load_hash_index_from(&self, dir: &Path) -> LocalHashIndex {
        let primary = dir.join("sync-index.json");
        let legacy = self.legacy_cache_dir().join("sync-index.json");
        fs::read(&primary)
            .or_else(|_| fs::read(&legacy))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    fn save_hash_index(&self, index: &LocalHashIndex) {
        let dir = self.cache_dir();
        if fs::create_dir_all(&dir).is_ok()
            && let Ok(bytes) = serde_json::to_vec(index)
        {
            let tmp = dir.join("sync-index.json.tmp");
            if fs::write(&tmp, bytes).is_ok() {
                let _ = fs::rename(&tmp, dir.join("sync-index.json"));
            }
        }
    }

    fn load_local_state(&self) -> LocalSyncState {
        self.load_local_state_from(&self.cache_dir())
    }

    fn load_local_state_readonly(&self) -> LocalSyncState {
        self.load_local_state_from(&self.existing_cache_dir())
    }

    fn load_local_state_from(&self, dir: &Path) -> LocalSyncState {
        let primary = dir.join("sync-state.json");
        let legacy = self.legacy_cache_dir().join("sync-state.json");
        let mut state = fs::read(&primary)
            .or_else(|_| fs::read(&legacy))
            .ok()
            .and_then(|b| serde_json::from_slice::<LocalSyncState>(&b).ok())
            .filter(|s| s.repo_id == self.config.repo_id)
            .unwrap_or_else(|| LocalSyncState {
                repo_id: self.config.repo_id.clone(),
                device_id: String::new(),
                baseline_snapshot_id: None,
                known_remote_blobs: BTreeSet::new(),
            });
        if state.device_id.is_empty() {
            state.device_id = derive_device_id(dir);
        }
        state
    }

    fn save_local_state(&self, state: &LocalSyncState) {
        self.save_local_state_without_cursor(state);
        self.publish_device_cursor(state);
    }

    fn save_local_state_without_cursor(&self, state: &LocalSyncState) {
        let dir = self.cache_dir();
        if fs::create_dir_all(&dir).is_ok()
            && let Ok(bytes) = serde_json::to_vec(state)
        {
            let tmp = dir.join("sync-state.json.tmp");
            if fs::write(&tmp, bytes).is_ok() {
                let _ = fs::rename(&tmp, dir.join("sync-state.json"));
            }
        }
    }

    fn publish_device_cursor(&self, state: &LocalSyncState) {
        let Some(ref baseline) = state.baseline_snapshot_id else {
            return;
        };
        if state.device_id.is_empty() {
            return;
        }
        let cursor = DeviceCursor {
            device_id: state.device_id.clone(),
            baseline_snapshot_id: baseline.clone(),
            updated_at_secs: now_unix_secs(),
        };
        if let Ok(bytes) = serde_json::to_vec(&cursor) {
            let key = format!("{CURSORS_PREFIX}{}.json", state.device_id);
            let _ = self.put_encrypted_or_plain(&key, &bytes);
        }
    }

    fn collect_active_peer_baselines(&self) -> BTreeSet<String> {
        self.collect_active_peer_baselines_from(self.load_local_state())
    }

    fn collect_active_peer_baselines_readonly(&self) -> BTreeSet<String> {
        self.collect_active_peer_baselines_from(self.load_local_state_readonly())
    }

    fn collect_active_peer_baselines_from(&self, local: LocalSyncState) -> BTreeSet<String> {
        let mut pinned = BTreeSet::new();
        if let Some(ref base) = local.baseline_snapshot_id {
            pinned.insert(base.clone());
        }
        let now = now_unix_secs();
        if let Ok(keys) = self.backend.list_prefix(CURSORS_PREFIX) {
            for key in keys {
                if !key.ends_with(".json") {
                    continue;
                }
                if let Ok(Some(bytes)) = self.get_decrypted_or_plain(&key)
                    && let Ok(cursor) = serde_json::from_slice::<DeviceCursor>(&bytes)
                    && now.saturating_sub(cursor.updated_at_secs) <= ACTIVE_CURSOR_MAX_AGE_SECS
                {
                    pinned.insert(cursor.baseline_snapshot_id);
                }
            }
        }
        pinned
    }
}

fn derive_device_id(cache_dir: &Path) -> String {
    let host = std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .unwrap_or_else(|_| "device".to_owned());
    let clean_host: String = host
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .take(24)
        .collect();
    let prefix = if clean_host.is_empty() {
        "device"
    } else {
        clean_host.as_str()
    };
    let hash = &sha256_hex(cache_dir.to_string_lossy().as_bytes())[..12];
    format!("{prefix}-{hash}")
}

fn sync_app_cache_root() -> PathBuf {
    if let Some(dir) = std::env::var_os("PICA_DATA_DIR")
        && !dir.is_empty()
    {
        return PathBuf::from(dir).join("sync-cache");
    }
    #[cfg(target_os = "windows")]
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(target_os = "macos")]
    let base = std::env::var_os("HOME")
        .map(PathBuf::from)
        .map(|home| home.join("Library").join("Application Support"));
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .map(|home| home.join(".local").join("share"))
        });
    base.unwrap_or_else(std::env::temp_dir)
        .join("pica")
        .join("sync-cache")
}

fn blob_object_key(sha256: &str) -> String {
    let prefix = sha256.get(..2).unwrap_or("00");
    format!("{BLOBS_PREFIX}{prefix}/{sha256}")
}

fn snapshot_object_key(id: &str) -> String {
    format!("{SNAPSHOTS_PREFIX}{id}.json")
}

fn entries_match_content(a: &[SnapshotEntry], b: &[SnapshotEntry]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b.iter())
            .all(|(x, y)| x.path == y.path && x.sha256 == y.sha256)
}

fn build_snapshot_manifest(
    entries: Vec<SnapshotEntry>,
    parent_id: Option<String>,
    note: &str,
) -> SnapshotManifest {
    let created_at_ms = now_unix_ms();
    let created_at_secs = created_at_ms / 1000;
    let total_bytes: u64 = entries.iter().map(|e| e.bytes).sum();
    let unique_blobs = entries
        .iter()
        .map(|e| e.sha256.as_str())
        .collect::<BTreeSet<_>>()
        .len();
    let mut fp_input = format!("{created_at_ms}:{note}:");
    for e in &entries {
        fp_input.push_str(&e.path);
        fp_input.push('=');
        fp_input.push_str(&e.sha256);
        fp_input.push(';');
    }
    let short = &sha256_hex(fp_input.as_bytes())[..8];
    let ts = Utc::now().format("%Y%m%dT%H%M%S%3fZ");
    let id = format!("{ts}-{short}");
    let device = std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .unwrap_or_else(|_| "pica-device".to_owned());
    SnapshotManifest {
        id,
        created_at_secs,
        created_at_ms,
        device,
        note: note.to_owned(),
        parent_id,
        entries,
        total_bytes,
        unique_blobs,
    }
}

fn conflict_copy_path(rel_path: &str, stamp: &str) -> String {
    let p = Path::new(rel_path);
    let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("file");
    let new_name = match p.extension().and_then(|e| e.to_str()) {
        Some(ext) => format!("{stem}.sync-conflict-{stamp}.{ext}"),
        None => format!("{stem}.sync-conflict-{stamp}"),
    };
    match p.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => {
            format!("{}/{new_name}", parent.to_string_lossy().replace('\\', "/"))
        }
        _ => new_name,
    }
}

fn now_unix_secs() -> u64 {
    now_unix_ms() / 1000
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}
