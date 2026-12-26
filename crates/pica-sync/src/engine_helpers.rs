//! Pure path, snapshot-manifest, timestamp, and device-identity helpers for [`crate::engine`].

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Utc};

use crate::crypto::{sha256_file, sha256_hex};
use crate::error::{SyncError, SyncResult};
use crate::model::{SnapshotEntry, SnapshotManifest};

/// Resolves the narrowest directory under `root` that can contain keys starting
/// with `norm_prefix`, avoiding walking unrelated shards such as `blobs/`.
pub(crate) fn prefix_start_dir(root: &Path, norm_prefix: &str) -> PathBuf {
    match norm_prefix.rsplit_once('/') {
        Some((dir_part, _)) if !norm_prefix.is_empty() => root.join(dir_part),
        _ => root.to_path_buf(),
    }
}

/// Computes streaming SHA-256 digests for `misses` in parallel (bounded to 8 workers).
pub(crate) fn hash_files_parallel(misses: &[(usize, PathBuf)]) -> SyncResult<Vec<(usize, String)>> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    if misses.len() <= 8 {
        let mut out = Vec::with_capacity(misses.len());
        for (i, path) in misses {
            out.push((*i, sha256_file(path)?));
        }
        return Ok(out);
    }
    let workers = std::thread::available_parallelism()
        .map_or(4, std::num::NonZeroUsize::get)
        .clamp(1, 8)
        .min(misses.len());
    let next_idx = AtomicUsize::new(0);
    let batches: Vec<SyncResult<Vec<(usize, String)>>> = std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(workers);
        for _ in 0..workers {
            let next_idx = &next_idx;
            handles.push(scope.spawn(move || {
                let mut local = Vec::new();
                loop {
                    let pos = next_idx.fetch_add(1, Ordering::Relaxed);
                    let Some((i, path)) = misses.get(pos) else {
                        break;
                    };
                    local.push((*i, sha256_file(path)?));
                }
                Ok(local)
            }));
        }
        handles
            .into_iter()
            .map(|h| {
                h.join()
                    .unwrap_or_else(|_| Err(SyncError::Format("hash worker panicked".into())))
            })
            .collect()
    });
    let mut out = Vec::with_capacity(misses.len());
    for batch in batches {
        out.extend(batch?);
    }
    Ok(out)
}

/// Loads all existing remote blob keys in a single prefix scan when more than
/// `REMOTE_BATCH_LIST_THRESHOLD` hashes are not covered by the latest snapshot.
pub(crate) fn fetch_remote_blob_keys(
    backend: &dyn crate::backend::SyncBackend,
    uncovered_count: usize,
) -> SyncResult<Option<std::collections::HashSet<String>>> {
    if uncovered_count > 16 {
        Ok(Some(
            backend.list_prefix(BLOBS_PREFIX)?.into_iter().collect(),
        ))
    } else {
        Ok(None)
    }
}

/// Checks whether `key` exists using a pre-fetched remote key set or a single `HEAD`.
pub(crate) fn remote_blob_exists(
    backend: &dyn crate::backend::SyncBackend,
    remote_keys: Option<&std::collections::HashSet<String>>,
    key: &str,
) -> SyncResult<bool> {
    match remote_keys {
        Some(keys) => Ok(keys.contains(key)),
        None => backend.head_object(key),
    }
}

pub(crate) fn matches_exclude_pattern(exclude: &[String], rel: &str) -> bool {
    exclude.iter().any(|pat| {
        let p = pat.trim().trim_matches('/');
        !p.is_empty()
            && if let Some(ext) = p.strip_prefix("*.") {
                rel.ends_with(&format!(".{ext}"))
            } else {
                rel == p || rel.starts_with(&format!("{p}/"))
            }
    })
}

/// Classifies one target file for `plan_restore` using `metadata.len()`, the
/// cached `(bytes, mtime)` SHA-256 index, and streaming SHA-256 on cache miss.
pub(crate) fn classify_restore_action(
    target: &Path,
    expected_bytes: u64,
    expected_sha256: &str,
    cached: Option<(u64, u64, u32, &str)>,
) -> SyncResult<crate::model::RestoreFileAction> {
    use crate::model::RestoreFileAction;
    let meta = match std::fs::metadata(target) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(RestoreFileAction::Create);
        }
        Err(err) => return Err(SyncError::io(target, err)),
    };
    if meta.len() != expected_bytes {
        return Ok(RestoreFileAction::Overwrite);
    }
    let (secs, nanos) = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or((0, 0), |d| (d.as_secs(), d.subsec_nanos()));
    let matches = match cached {
        Some((cb, cs, cn, csha)) if cb == expected_bytes && cs == secs && cn == nanos => {
            csha == expected_sha256
        }
        _ => sha256_file(target)? == expected_sha256,
    };
    Ok(if matches {
        RestoreFileAction::Unchanged
    } else {
        RestoreFileAction::Overwrite
    })
}

/// Lists local repository files under `prefix` starting directly at the narrowest
/// matching directory so `"snapshots/"` and `"cursors/"` never traverse `blobs/`.
pub(crate) fn list_local_prefix_with_sizes(
    root: &Path,
    prefix: &str,
) -> SyncResult<Vec<(String, u64)>> {
    let norm_prefix = prefix.trim_start_matches('/');
    let start_dir = prefix_start_dir(root, norm_prefix);
    if !start_dir.exists() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    let mut stack = vec![start_dir];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            let path = entry.path();
            if ft.is_dir() {
                stack.push(path);
            } else if ft.is_file() {
                if entry.file_name().to_string_lossy().ends_with(".pica-tmp") {
                    continue;
                }
                if let Ok(rel) = path.strip_prefix(root) {
                    let rel_str = rel
                        .components()
                        .map(|c| c.as_os_str().to_string_lossy())
                        .collect::<Vec<_>>()
                        .join("/");
                    if rel_str.starts_with(norm_prefix) {
                        let size = entry.metadata().map_or(0, |m| m.len());
                        out.push((rel_str, size));
                    }
                }
            }
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

pub(crate) const SNAPSHOTS_PREFIX: &str = "snapshots/";
pub(crate) const BLOBS_PREFIX: &str = "blobs/";

pub(crate) fn derive_device_id(cache_dir: &Path) -> String {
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

pub(crate) fn sync_app_cache_root() -> PathBuf {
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

pub(crate) fn blob_object_key(sha256: &str) -> String {
    let prefix = sha256.get(..2).unwrap_or("00");
    format!("{BLOBS_PREFIX}{prefix}/{sha256}")
}

pub(crate) fn snapshot_object_key(id: &str) -> String {
    format!("{SNAPSHOTS_PREFIX}{id}.json")
}

pub(crate) fn entries_match_content(a: &[SnapshotEntry], b: &[SnapshotEntry]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b.iter())
            .all(|(x, y)| x.path == y.path && x.sha256 == y.sha256)
}

pub(crate) fn snapshot_timestamp_ms(snap: &SnapshotManifest) -> u64 {
    if snap.created_at_ms > 0 {
        snap.created_at_ms
    } else {
        snap.created_at_secs.saturating_mul(1000)
    }
}

/// Builds a new snapshot manifest whose timestamp and ID prefix are strictly
/// monotonic relative to `parent_ms`, preventing same-millisecond ordering inversions.
pub(crate) fn build_snapshot_manifest(
    entries: Vec<SnapshotEntry>,
    parent_id: Option<String>,
    parent_ms: u64,
    note: &str,
) -> SnapshotManifest {
    let created_at_ms = now_unix_ms().max(parent_ms.saturating_add(1));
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
    let dt = i64::try_from(created_at_ms)
        .ok()
        .and_then(DateTime::<Utc>::from_timestamp_millis)
        .unwrap_or_else(Utc::now);
    let ts = dt.format("%Y%m%dT%H%M%S%3fZ");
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

pub(crate) fn conflict_copy_path(rel_path: &str, stamp: &str) -> String {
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

pub(crate) fn now_unix_secs() -> u64 {
    now_unix_ms() / 1000
}

pub(crate) fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}
