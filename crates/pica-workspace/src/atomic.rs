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
/// given the permissions of the existing file, and renamed over the target.
/// An existing read-only target is refused with [`WorkspaceError::ReadOnly`].
/// On failure the original is untouched and the temporary file is removed.
pub(crate) fn write_atomic(real: &Path, bytes: &[u8]) -> Result<(), WorkspaceError> {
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
    temp.write_all(bytes).map_err(io)?;
    temp.as_file().sync_all().map_err(io)?;
    if let Some(existing) = existing {
        temp.as_file()
            .set_permissions(existing.permissions())
            .map_err(io)?;
    }
    temp.persist(real).map_err(|error| io(error.error))?;
    Ok(())
}
