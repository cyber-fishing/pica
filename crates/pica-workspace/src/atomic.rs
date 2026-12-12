//! Atomic file replacement (docs/architecture §11.1).

use std::io::Write;
use std::path::Path;

use tempfile::Builder;

use crate::error::WorkspaceError;

/// Permissions given to files that did not exist before (unix only; elsewhere
/// the platform default applies).
#[cfg(unix)]
const NEW_FILE_MODE: u32 = 0o644;

/// Atomically replaces `real` with `bytes`.
///
/// `real` must already be a sandbox-checked real path (no symbolic link in it).
/// The bytes go to a temporary file in the same directory, which is synced,
/// given the permissions of the existing file, and renamed over the target;
/// the parent directory is then synced where the platform allows it.
/// An existing read-only target is refused with [`WorkspaceError::ReadOnly`].
/// On failure the original is untouched and the temporary file is removed.
///
/// This is crash-consistent replacement (readers see the old or the new file),
/// not a power-loss guarantee: directory syncing is best-effort and the disk's
/// own write cache is outside this function's control.
pub(crate) fn write_atomic(real: &Path, bytes: &[u8]) -> Result<(), WorkspaceError> {
    write_atomic_checked(real, bytes, || Ok(()))
}

/// Stage the complete replacement first, then recheck the input immediately
/// before committing it. A failed check drops the temporary file.
pub(crate) fn write_atomic_checked(
    real: &Path,
    bytes: &[u8],
    check: impl FnOnce() -> Result<(), WorkspaceError>,
) -> Result<(), WorkspaceError> {
    write_atomic_with(real, |file| file.write_all(bytes), check)
}

/// Write into the sibling temporary file incrementally. The same permissions,
/// durability and last-moment disk check apply to both byte and stream writes.
pub(crate) fn write_atomic_with(
    real: &Path,
    write: impl FnOnce(&mut std::fs::File) -> std::io::Result<()>,
    check: impl FnOnce() -> Result<(), WorkspaceError>,
) -> Result<(), WorkspaceError> {
    let io = |source: std::io::Error| WorkspaceError::from_io(real, source);
    let directory = real.parent().ok_or_else(|| WorkspaceError::InvalidPath {
        path: real.to_path_buf(),
        reason: "path has no parent directory",
    })?;
    let existing = match std::fs::metadata(real) {
        Ok(meta) => Some(meta),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(io(error)),
    };
    if existing
        .as_ref()
        .is_some_and(|meta| meta.permissions().readonly())
    {
        return Err(WorkspaceError::ReadOnly {
            path: real.to_path_buf(),
        });
    }

    let mut builder = Builder::new();
    builder.prefix(".pica-save-").suffix(".tmp");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(NEW_FILE_MODE));
    }
    let mut temp = builder.tempfile_in(directory).map_err(io)?;
    write(temp.as_file_mut()).map_err(io)?;
    if let Some(existing) = existing {
        temp.as_file()
            .set_permissions(existing.permissions())
            .map_err(io)?;
    }
    temp.as_file().sync_all().map_err(io)?;
    check()?;
    persist_atomic(temp, real).map_err(io)?;
    sync_directory(directory);
    Ok(())
}

#[cfg(not(windows))]
fn persist_atomic(temp: tempfile::NamedTempFile, real: &Path) -> std::io::Result<()> {
    temp.persist(real).map(|_| ()).map_err(|error| error.error)
}

#[cfg(windows)]
fn persist_atomic(mut temp: tempfile::NamedTempFile, real: &Path) -> std::io::Result<()> {
    // Windows Defender, search indexers, or directory watchers can hold a brief
    // transient lock (`ERROR_ACCESS_DENIED` = 5 / `ERROR_SHARING_VIOLATION` = 32)
    // on newly written files during atomic rename; retry with short backoff.
    for delay_ms in [5_u64, 10, 20, 40, 80] {
        match temp.persist(real) {
            Ok(_) => return Ok(()),
            Err(err)
                if err.error.kind() == std::io::ErrorKind::PermissionDenied
                    || matches!(err.error.raw_os_error(), Some(5 | 32)) =>
            {
                temp = err.file;
                std::thread::sleep(std::time::Duration::from_millis(delay_ms));
            }
            Err(err) => return Err(err.error),
        }
    }
    temp.persist(real).map(|_| ()).map_err(|error| error.error)
}

/// Flushes the directory entry created by a rename so it survives a crash.
///
/// Best effort: the rename has already taken effect, so a platform or file
/// system that cannot open or sync a directory (Windows, some network mounts)
/// must not turn a completed replacement into a reported failure.
pub(crate) fn sync_directory(directory: &Path) {
    #[cfg(unix)]
    {
        let _ = std::fs::File::open(directory).and_then(|handle| handle.sync_all());
    }
    #[cfg(not(unix))]
    let _ = directory;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacement_keeps_content_names_and_leaves_no_temp_file() {
        let dir = tempfile::tempdir().expect("dir");
        let target = dir.path().join("笔记 🙂.md");
        write_atomic(&target, "第一\r\n".as_bytes()).expect("create");
        write_atomic(&target, "第二\r\n".as_bytes()).expect("replace");
        assert_eq!(std::fs::read(&target).expect("read"), "第二\r\n".as_bytes());
        let names: Vec<_> = std::fs::read_dir(dir.path())
            .expect("list")
            .map(|entry| entry.expect("entry").file_name())
            .collect();
        assert_eq!(names, ["笔记 🙂.md"]);
    }

    #[cfg(unix)]
    #[test]
    fn existing_permissions_survive_the_replacement() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().expect("dir");
        let target = dir.path().join("private.md");
        std::fs::write(&target, "old").expect("seed");
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o640)).expect("mode");
        write_atomic(&target, b"new").expect("replace");
        let mode = std::fs::metadata(&target)
            .expect("meta")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o640);
    }

    #[test]
    fn syncing_a_missing_directory_is_not_a_failure() {
        sync_directory(Path::new("/definitely/not/a/directory"));
    }
}
