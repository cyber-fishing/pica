//! `create_file`, `create_dir` and `rename`: the mutating file operations.
//!
//! Each one re-validates its paths against the file system immediately before
//! touching the disk, so a [`WorkspacePath`] obtained earlier can never become
//! an escape.

use std::fs::Metadata;
use std::path::{Path, PathBuf};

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
    /// The errors of [`WorkspaceSession::check_create`], except that
    /// [`WorkspaceError::AlreadyExists`] is only returned when `overwrite` is
    /// false, plus [`WorkspaceError::Io`].
    pub fn create_file(
        &mut self,
        path: &WorkspacePath,
        content: &str,
        overwrite: bool,
    ) -> Result<(), WorkspaceError> {
        let real = self.creation_target(path, overwrite)?;
        if let Some(parent) = real.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| WorkspaceError::from_io(shown(path), error))?;
        }
        write_atomic(&real, content.as_bytes())?;
        self.diagnostics_cache.invalidate_path(path);
        Ok(())
    }

    /// Creates an empty note in an existing workspace directory (or the root).
    /// The local minute is followed by a numeric suffix on collision.
    ///
    /// # Errors
    ///
    /// Returns a workspace error for an invalid directory, exhausted names or I/O failure.
    pub fn create_timestamped_note(
        &mut self,
        directory: Option<&WorkspacePath>,
    ) -> Result<WorkspacePath, WorkspaceError> {
        let (path, pending) = self.reserve_timestamped_note(directory)?;
        pending.sync()?;
        Ok(path)
    }

    /// Reserve a new timestamped note without waiting for the filesystem
    /// flush. The caller owns the returned [crate::PendingNoteSync].
    ///
    /// # Errors
    ///
    /// Returns the same path and creation errors as [Self::create_timestamped_note].
    pub fn reserve_timestamped_note(
        &mut self,
        directory: Option<&WorkspacePath>,
    ) -> Result<(WorkspacePath, crate::PendingNoteSync), WorkspaceError> {
        use crate::inbox::{
            DEFAULT_MAX_NAME_ATTEMPTS, create_empty_note, format_numbered_filename, local_note_stem,
        };
        let stem = local_note_stem();
        for attempt in 1..=DEFAULT_MAX_NAME_ATTEMPTS {
            let name = format_numbered_filename(&stem, "md", attempt);
            let path = match directory {
                Some(dir) => dir.join(&name),
                None => self.resolve(&name)?,
            };
            let real = match self.creation_target(&path, false) {
                Err(WorkspaceError::AlreadyExists { .. } | WorkspaceError::DocumentOpen { .. }) => {
                    continue;
                }
                result => result?,
            };
            match create_empty_note(&real) {
                Ok(pending) => return Ok((path, pending)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(WorkspaceError::from_io(shown(&path), e)),
            }
        }
        Err(WorkspaceError::AlreadyExists {
            path: PathBuf::from(format!("{stem}.md")),
        })
    }

    /// Checks every precondition of [`WorkspaceSession::create_file`] without
    /// `overwrite` and changes nothing: no directory is created.
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError::AlreadyExists`] when the file exists,
    /// [`WorkspaceError::NotAFile`] when a directory is in the way,
    /// [`WorkspaceError::DocumentOpen`] when a document is open for the file,
    /// [`WorkspaceError::OutsideWorkspace`] or [`WorkspaceError::Io`].
    pub fn check_create(&self, path: &WorkspacePath) -> Result<(), WorkspaceError> {
        self.creation_target(path, false).map(|_| ())
    }

    /// The one implementation of the creation rules: the real path to write.
    fn creation_target(
        &self,
        path: &WorkspacePath,
        overwrite: bool,
    ) -> Result<PathBuf, WorkspaceError> {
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
        Ok(real)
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

    /// Moves a file, directory or symbolic link to the operating system's
    /// trash. The entry itself is checked immediately before the operation;
    /// a link is trashed as a link, never followed to its target.
    ///
    /// Deletion is refused when any open document is the target, is inside the
    /// target directory, or has the same file identity. This conservative rule
    /// protects dirty buffers and keeps every open document's path valid. A
    /// trash failure is returned without permanently deleting the entry.
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError::DocumentOpen`] for an affected open document,
    /// [`WorkspaceError::NotFound`] when the entry is missing,
    /// [`WorkspaceError::OutsideWorkspace`] for a sandbox escape,
    /// [`WorkspaceError::Trash`] when the system trash fails, or the sandbox's
    /// other path and I/O errors.
    pub fn delete(&mut self, path: &WorkspacePath) -> Result<(), WorkspaceError> {
        let real = self.deletion_target(path)?;
        trash::delete(&real).map_err(|error| WorkspaceError::Trash {
            path: shown(path),
            reason: error.to_string(),
        })?;
        self.diagnostics_cache.invalidate_path(path);
        Ok(())
    }

    /// Checks every precondition of [`WorkspaceSession::delete`] without
    /// touching the directory entry or the system trash.
    ///
    /// # Errors
    ///
    /// Returns the sandbox, missing-entry and [`WorkspaceError::DocumentOpen`]
    /// errors of `delete`, but not errors that only the platform trash reports.
    pub fn check_delete(&self, path: &WorkspacePath) -> Result<(), WorkspaceError> {
        self.deletion_target(path).map(|_| ())
    }

    /// Revalidates the entry and protects all open documents in its scope.
    fn deletion_target(&self, path: &WorkspacePath) -> Result<PathBuf, WorkspaceError> {
        let real = self.checked_entry(path)?;
        let metadata = std::fs::symlink_metadata(&real)
            .map_err(|error| WorkspaceError::from_io(shown(path), error))?;
        let is_link = metadata.file_type().is_symlink();
        let canonical = (!is_link)
            .then(|| std::fs::canonicalize(&real))
            .transpose()
            .map_err(|error| WorkspaceError::from_io(shown(path), error))?;
        let identity = (!is_link && !metadata.is_dir())
            .then(|| file_id(&metadata))
            .flatten();
        for (_, open) in self.registry.iter() {
            let lexical = open.path.rebase(path, path).is_some();
            let physical = canonical
                .as_ref()
                .is_some_and(|canonical| open.canonical.starts_with(canonical));
            let same_file = identity.is_some() && identity == open.file_id;
            if lexical || physical || same_file {
                return Err(WorkspaceError::DocumentOpen { path: shown(path) });
            }
        }
        Ok(real)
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
    /// The errors of [`WorkspaceSession::check_rename`], plus
    /// [`WorkspaceError::Io`].
    ///
    /// [`DocumentId`]: crate::DocumentId
    pub fn rename(
        &mut self,
        from: &WorkspacePath,
        to: &WorkspacePath,
    ) -> Result<(), WorkspaceError> {
        let plan = self.rename_plan(from, to)?;
        // Parents first: the moved link's target is resolved from the new
        // location, which must exist. Empty directories inside the root are the
        // only side effect of a refused move.
        std::fs::create_dir_all(&plan.new_parent)
            .map_err(|error| WorkspaceError::from_io(shown(to), error))?;
        // A moved symlink leaves its target where it is; only real moves shift
        // the canonical paths of open documents.
        let is_link = plan.from_meta.file_type().is_symlink();
        if is_link {
            sandbox::check_moved_link(&self.root, &plan.from_abs, &plan.new_parent, &shown(to))?;
        }
        let from_real = if is_link {
            None
        } else {
            std::fs::canonicalize(&plan.from_abs).ok()
        };
        // A hidden document must not become public by moving: the website list
        // names the new path before the entry moves. If that cannot be written,
        // nothing moves.
        let is_dir = plan.from_meta.is_dir();
        let listed = self.protect_site_move(from, to, is_dir)?;
        std::fs::rename(&plan.from_abs, &plan.to_abs)
            .map_err(|error| WorkspaceError::from_io(shown(from), error))?;
        if listed {
            self.finish_site_move(from, to, is_dir);
        }
        let to_real = from_real
            .as_ref()
            .and_then(|_| std::fs::canonicalize(&plan.to_abs).ok());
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
        if is_dir {
            self.diagnostics_cache.clear();
        } else {
            self.diagnostics_cache.invalidate_path(from);
            self.diagnostics_cache.invalidate_path(to);
        }
        Ok(())
    }

    /// Checks the preconditions of [`WorkspaceSession::rename`] and changes
    /// nothing: no directory is created. The one check that needs the new
    /// parent directory to exist (that a moved symbolic link still points
    /// inside the root) is made by `rename` itself.
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError::NotFound`] when `from` is missing,
    /// [`WorkspaceError::SaveInProgress`] when a background save of an open
    /// document at or under `from` is in flight,
    /// [`WorkspaceError::AlreadyExists`] when `to` exists (a case-only rename of
    /// the same entry excepted), [`WorkspaceError::InvalidPath`] when moving a
    /// directory into itself, [`WorkspaceError::OutsideWorkspace`] or
    /// [`WorkspaceError::Io`].
    pub fn check_rename(
        &self,
        from: &WorkspacePath,
        to: &WorkspacePath,
    ) -> Result<(), WorkspaceError> {
        let plan = self.rename_plan(from, to)?;
        if plan.from_meta.file_type().is_symlink() && plan.new_parent.is_dir() {
            sandbox::check_moved_link(&self.root, &plan.from_abs, &plan.new_parent, &shown(to))?;
        }
        Ok(())
    }

    /// Refuses to move `from` while a background save of an open document at
    /// or under it is in flight: the write would recreate the old path.
    fn refuse_while_saving(&self, from: &WorkspacePath) -> Result<(), WorkspaceError> {
        for id in self.registry.ids() {
            if let Some(open) = self.registry.get(id)
                && open.saving
                && open.path.rebase(from, from).is_some()
            {
                return Err(WorkspaceError::SaveInProgress {
                    path: shown(&open.path),
                });
            }
        }
        Ok(())
    }

    /// The one implementation of the rename rules that need no side effect.
    fn rename_plan(
        &self,
        from: &WorkspacePath,
        to: &WorkspacePath,
    ) -> Result<RenamePlan, WorkspaceError> {
        if from == to {
            return Err(WorkspaceError::AlreadyExists { path: shown(to) });
        }
        self.refuse_while_saving(from)?;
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
        let new_parent = to_abs
            .parent()
            .ok_or_else(|| WorkspaceError::InvalidPath {
                path: shown(to),
                reason: "path has no parent directory",
            })?
            .to_path_buf();
        Ok(RenamePlan {
            from_abs,
            to_abs,
            from_meta,
            new_parent,
        })
    }
}

/// What a rename that passed the side-effect free checks will do.
struct RenamePlan {
    from_abs: PathBuf,
    to_abs: PathBuf,
    from_meta: Metadata,
    new_parent: PathBuf,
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
