//! `create_file`, `create_dir` and `rename`: the mutating file operations.
//!
//! Each one re-validates its paths against the file system immediately before
//! touching the disk, so a [`WorkspacePath`] obtained earlier can never become
//! an escape.

use std::fs::Metadata;
use std::path::Path;

use crate::atomic::write_atomic;
use crate::error::WorkspaceError;
use crate::path::WorkspacePath;
use crate::registry::file_id;
use crate::sandbox;
use crate::session::{WorkspaceSession, shown};

impl WorkspaceSession {
    /// Creates a file with `content`, creating missing parent directories. The
    /// write is atomic.
    ///
    /// A file that has an open document is never rewritten, even with
    /// `overwrite`: callers must edit open documents through their
    /// `DocumentSession`.
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError::AlreadyExists`] when the file exists and
    /// `overwrite` is false, [`WorkspaceError::NotAFile`] when a directory is in
    /// the way, [`WorkspaceError::DocumentOpen`] when a document is open for the
    /// file, [`WorkspaceError::ReadOnly`] when overwriting a read-only file,
    /// [`WorkspaceError::OutsideWorkspace`] or [`WorkspaceError::Io`].
    pub fn create_file(
        &mut self,
        path: &WorkspacePath,
        content: &str,
        overwrite: bool,
    ) -> Result<(), WorkspaceError> {
        let real = self.checked_real(path)?;
        match std::fs::metadata(&real) {
            Ok(meta) => {
                if self.registry.lookup(&real, file_id(&meta)).is_some() {
                    return Err(WorkspaceError::DocumentOpen { path: shown(path) });
                }
                if !overwrite {
                    return Err(WorkspaceError::AlreadyExists { path: shown(path) });
                }
                if meta.is_dir() {
                    return Err(WorkspaceError::NotAFile { path: shown(path) });
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if self.registry.lookup(&real, None).is_some() {
                    return Err(WorkspaceError::DocumentOpen { path: shown(path) });
                }
            }
            Err(error) => return Err(WorkspaceError::from_io(shown(path), error)),
        }
        if let Some(parent) = real.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| WorkspaceError::from_io(shown(path), error))?;
        }
        write_atomic(&real, content.as_bytes())
    }

    /// Creates a directory and any missing parents.
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError::AlreadyExists`] when anything exists at `path`
    /// and [`WorkspaceError::OutsideWorkspace`] when it now leads out of the root.
    pub fn create_dir(&mut self, path: &WorkspacePath) -> Result<(), WorkspaceError> {
        let real = self.checked_real(path)?;
        if std::fs::symlink_metadata(&real).is_ok() {
            return Err(WorkspaceError::AlreadyExists { path: shown(path) });
        }
        std::fs::create_dir_all(&real).map_err(|error| WorkspaceError::from_io(shown(path), error))
    }

    /// Renames or moves a file or directory, creating missing parents of `to`.
    /// Open documents under `from` keep their [`DocumentId`] and get the new path.
    ///
    /// The entries themselves are moved: a symbolic link moves as a link, and
    /// is refused if its target would resolve outside the root from the new
    /// location. Links inside a moved directory are not scanned; the use-time
    /// check catches them when they are next used.
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError::NotFound`] when `from` is missing,
    /// [`WorkspaceError::AlreadyExists`] when `to` exists (a case-only rename of
    /// the same entry excepted), [`WorkspaceError::InvalidPath`] when moving a
    /// directory into itself or [`WorkspaceError::OutsideWorkspace`].
    ///
    /// [`DocumentId`]: crate::DocumentId
    pub fn rename(
        &mut self,
        from: &WorkspacePath,
        to: &WorkspacePath,
    ) -> Result<(), WorkspaceError> {
        if from == to {
            return Err(WorkspaceError::AlreadyExists { path: shown(to) });
        }
        if to.rebase(from, from).is_some() {
            return Err(WorkspaceError::InvalidPath {
                path: shown(to),
                reason: "cannot move a path into itself",
            });
        }
        let (from_abs, to_abs) = (self.checked_entry(from)?, self.checked_entry(to)?);
        let from_meta = std::fs::symlink_metadata(&from_abs)
            .map_err(|error| WorkspaceError::from_io(shown(from), error))?;
        match std::fs::symlink_metadata(&to_abs) {
            Ok(to_meta) => {
                if !same_entry(&from_abs, &from_meta, &to_abs, &to_meta) {
                    return Err(WorkspaceError::AlreadyExists { path: shown(to) });
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(WorkspaceError::from_io(shown(to), error)),
        }
        let new_parent = to_abs.parent().ok_or_else(|| WorkspaceError::InvalidPath {
            path: shown(to),
            reason: "path has no parent directory",
        })?;
        // Parents first: the moved link's target is resolved from the new
        // location, which must exist. Empty directories inside the root are the
        // only side effect of a refused move.
        std::fs::create_dir_all(new_parent)
            .map_err(|error| WorkspaceError::from_io(shown(to), error))?;
        // A moved symlink leaves its target where it is; only real moves shift
        // the canonical paths of open documents.
        let is_link = from_meta.file_type().is_symlink();
        if is_link {
            sandbox::check_moved_link(&self.root, &from_abs, new_parent, &shown(to))?;
        }
        let from_real = if is_link {
            None
        } else {
            std::fs::canonicalize(&from_abs).ok()
        };
        std::fs::rename(&from_abs, &to_abs)
            .map_err(|error| WorkspaceError::from_io(shown(from), error))?;
        let to_real = from_real
            .as_ref()
            .and_then(|_| std::fs::canonicalize(&to_abs).ok());
        for id in self.registry.ids() {
            let Some(open) = self.registry.get(id) else {
                continue;
            };
            let path = open.path.rebase(from, to);
            let canonical = match (&from_real, &to_real) {
                (Some(old), Some(new)) => open.canonical.strip_prefix(old).ok().map(|rest| {
                    if rest.as_os_str().is_empty() {
                        new.clone()
                    } else {
                        new.join(rest)
                    }
                }),
                _ => None,
            };
            if path.is_some() || canonical.is_some() {
                self.registry.relocate(id, path, canonical);
            }
        }
        Ok(())
    }
}

/// Whether `to` is the very directory entry `from`, spelled differently (a
/// case-only rename on a case-insensitive file system). Decided from the
/// entries, never from where a link points: same parent, names equal ignoring
/// case, and, where the platform has file identities, the same `(dev, ino)`.
fn same_entry(from: &Path, from_meta: &Metadata, to: &Path, to_meta: &Metadata) -> bool {
    let same_identity = match (file_id(from_meta), file_id(to_meta)) {
        (Some(a), Some(b)) => a == b,
        _ => true,
    };
    let lowered = |path: &Path| path.file_name().map(|n| n.to_string_lossy().to_lowercase());
    same_identity && from.parent() == to.parent() && lowered(from) == lowered(to)
}
