//! Crash-safe atomic file replacement and corrupt-file immunity helpers for `pica-sync`.

use std::fs;
use std::io::{ErrorKind, Write as _};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::de::DeserializeOwned;

use crate::error::{SyncError, SyncResult};

static NEXT_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Atomically writes `bytes` to `target` via a unique sibling temp file,
/// `sync_all` (`fsync`), and atomic rename (cleaning up the temp file on failure).
pub(crate) fn write_atomic_synced(target: &Path, bytes: &[u8]) -> SyncResult<()> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|e| SyncError::io(parent, e))?;
    }
    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("pica-sync");
    let seq = NEXT_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = target.with_file_name(format!(".{name}.{}.{seq}.pica-tmp", std::process::id()));
    let write_res = (|| -> std::io::Result<()> {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(SyncError::io(&tmp, e));
    }
    if let Err(e) = fs::rename(&tmp, target) {
        let _ = fs::remove_file(&tmp);
        return Err(SyncError::io(target, e));
    }
    #[cfg(unix)]
    if let Some(parent) = target.parent()
        && let Ok(dir) = fs::File::open(parent)
    {
        let _ = dir.sync_all();
    }
    Ok(())
}

/// Returns `true` when `path` already exists on disk but cannot be read or
/// deserialized as `T`. Callers must refuse to silently overwrite such files.
pub(crate) fn is_corrupt_json_file<T: DeserializeOwned>(path: &Path) -> bool {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice::<T>(&bytes).is_err(),
        Err(err) if err.kind() == ErrorKind::NotFound => false,
        Err(_) => true,
    }
}
