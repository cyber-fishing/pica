//! Pure path, snapshot-manifest, timestamp, and device-identity helpers for [`crate::engine`].

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Utc};

use crate::crypto::sha256_hex;
use crate::model::{SnapshotEntry, SnapshotManifest};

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
