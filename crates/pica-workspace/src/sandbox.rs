//! The sandbox gate: turns user-supplied path strings into [`WorkspacePath`]s
//! that provably lie inside the canonical workspace root, and re-validates them
//! at use time.
//!
//! # Known limitation
//!
//! A residual race remains between the use-time check and the write: if another
//! process swaps in a symbolic link in that instant, the write can follow it.
//! Closing it needs fd-relative `openat` / `O_NOFOLLOW` walking, which is
//! deferred.

use std::ffi::OsString;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use crate::error::WorkspaceError;
use crate::path::WorkspacePath;

/// Resolves `input`, a workspace-relative path or an absolute path inside
/// `root`, which must be canonical.
///
/// The target need not exist: its deepest existing ancestor is canonicalised
/// (following symlinks) and the remaining components are appended lexically.
/// A path whose real location is not inside `root` is rejected, which covers
/// symlinks that point out of the workspace both as target and as an
/// intermediate directory. A path whose real location is the root itself is
/// rejected as invalid, whatever the spelling.
pub(crate) fn resolve(root: &Path, input: &str) -> Result<WorkspacePath, WorkspaceError> {
    let given = PathBuf::from(input);
    let invalid = |reason: &'static str| WorkspaceError::InvalidPath {
        path: given.clone(),
        reason,
    };
    if input.is_empty() {
        return Err(invalid("path is empty"));
    }
    if input.contains('\0') {
        return Err(invalid("path contains a NUL byte"));
    }

    let relative = if given.is_absolute() {
        match given.strip_prefix(root) {
            Ok(stripped) => stripped.to_path_buf(),
            Err(_) => {
                let real = real_location(&given).map_err(|failure| failure.into_error(&given))?;
                real.strip_prefix(root)
                    .map_err(|_| WorkspaceError::OutsideWorkspace {
                        path: given.clone(),
                    })?
                    .to_path_buf()
            }
        }
    } else {
        given.clone()
    };

    let mut parts: Vec<String> = Vec::new();
    for component in relative.components() {
        match component {
            Component::Normal(name) => {
                let name = name
                    .to_str()
                    .ok_or_else(|| invalid("path is not valid UTF-8"))?;
                parts.push(name.to_owned());
            }
            Component::CurDir => {}
            Component::ParentDir if parts.is_empty() => {
                return Err(WorkspaceError::OutsideWorkspace {
                    path: given.clone(),
                });
            }
            Component::ParentDir => return Err(invalid("`..` components are not allowed")),
            Component::RootDir | Component::Prefix(_) => {
                return Err(invalid("path has a root or drive prefix"));
            }
        }
    }
    if parts.is_empty() {
        return Err(invalid("path refers to the workspace root"));
    }
    let path = WorkspacePath::from_normalized(parts.join("/"));
    check_real(root, &path, &given)?;
    Ok(path)
}

/// Re-validates `path` against the file system now and returns the real
/// location its content lives at (symlinks followed, missing tail appended).
///
/// This is the use-time check: every operation calls it right before touching
/// the disk, because the tree may have changed since the path was resolved.
/// `shown` is only used in error values.
pub(crate) fn check_real(
    root: &Path,
    path: &WorkspacePath,
    shown: &Path,
) -> Result<PathBuf, WorkspaceError> {
    let parts: Vec<&str> = path.components().collect();
    let real = locate(root, &parts, shown)?;
    if real == root {
        return Err(WorkspaceError::InvalidPath {
            path: shown.to_path_buf(),
            reason: "path refers to the workspace root",
        });
    }
    Ok(real)
}

/// Like [`check_real`] but for the directory entry itself: only the parent is
/// resolved, the final component is never followed. Used where the entry (for
/// example a symbolic link) is the subject of the operation.
pub(crate) fn check_entry(
    root: &Path,
    path: &WorkspacePath,
    shown: &Path,
) -> Result<PathBuf, WorkspaceError> {
    let parts: Vec<&str> = path.components().collect();
    let Some((name, parents)) = parts.split_last() else {
        return Err(WorkspaceError::InvalidPath {
            path: shown.to_path_buf(),
            reason: "path is empty",
        });
    };
    Ok(locate(root, parents, shown)?.join(name))
}

/// Verifies that the symbolic link at `link`, once moved into the existing
/// directory `new_parent`, would still point inside `root`.
pub(crate) fn check_moved_link(
    root: &Path,
    link: &Path,
    new_parent: &Path,
    shown: &Path,
) -> Result<(), WorkspaceError> {
    let target = std::fs::read_link(link).map_err(|error| WorkspaceError::from_io(shown, error))?;
    let resolved = if target.is_absolute() {
        target
    } else {
        new_parent.join(target)
    };
    let real = real_location(&resolved).map_err(|failure| failure.into_error(shown))?;
    if real.starts_with(root) {
        Ok(())
    } else {
        Err(WorkspaceError::OutsideWorkspace {
            path: shown.to_path_buf(),
        })
    }
}

/// Where a save of the document whose canonical path was `canonical` must
/// write: the parent directory is canonicalised and must be inside `root`; an
/// existing file is canonicalised too (a symbolic link is followed to its real
/// target, which must also be inside `root`), otherwise the file name is
/// appended to the canonical parent.
pub(crate) fn save_target(root: &Path, canonical: &Path) -> Result<PathBuf, WorkspaceError> {
    let outside = || WorkspaceError::OutsideWorkspace {
        path: canonical.to_path_buf(),
    };
    let (Some(parent), Some(name)) = (canonical.parent(), canonical.file_name()) else {
        return Err(WorkspaceError::InvalidPath {
            path: canonical.to_path_buf(),
            reason: "path has no parent directory",
        });
    };
    let real_parent =
        std::fs::canonicalize(parent).map_err(|error| WorkspaceError::from_io(canonical, error))?;
    if !real_parent.starts_with(root) {
        return Err(outside());
    }
    let candidate = real_parent.join(name);
    match std::fs::canonicalize(&candidate) {
        Ok(real) if real.starts_with(root) => Ok(real),
        Ok(_) => Err(outside()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(candidate),
        Err(error) => Err(WorkspaceError::from_io(canonical, error)),
    }
}

/// Resolves `root` joined with `parts` and requires the result inside `root`.
fn locate(root: &Path, parts: &[&str], shown: &Path) -> Result<PathBuf, WorkspaceError> {
    let candidate = parts
        .iter()
        .fold(root.to_path_buf(), |acc, part| acc.join(part));
    let real = real_location(&candidate).map_err(|failure| failure.into_error(shown))?;
    if real.starts_with(root) {
        Ok(real)
    } else {
        Err(WorkspaceError::OutsideWorkspace {
            path: shown.to_path_buf(),
        })
    }
}

/// Why a real location could not be determined.
enum Failure {
    Invalid(&'static str),
    Io(std::io::Error),
}

impl Failure {
    /// Converts the failure into the error reported for `shown`.
    fn into_error(self, shown: &Path) -> WorkspaceError {
        match self {
            Self::Invalid(reason) => WorkspaceError::InvalidPath {
                path: shown.to_path_buf(),
                reason,
            },
            Self::Io(source) => WorkspaceError::from_io(shown, source),
        }
    }
}

/// Canonicalises the deepest existing ancestor of `path` and appends the
/// components below it that do not exist yet.
fn real_location(path: &Path) -> Result<PathBuf, Failure> {
    let mut current = path.to_path_buf();
    let mut missing: Vec<OsString> = Vec::new();
    loop {
        match std::fs::symlink_metadata(&current) {
            Ok(_) => {
                let mut real = std::fs::canonicalize(&current)
                    .map_err(|_| Failure::Invalid("dangling or unresolvable symbolic link"))?;
                real.extend(missing.iter().rev());
                return Ok(real);
            }
            Err(error)
                if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) =>
            {
                let name = current
                    .file_name()
                    .ok_or(Failure::Invalid("`..` components are not allowed"))?
                    .to_owned();
                missing.push(name);
                if !current.pop() {
                    return Err(Failure::Invalid("path has no existing ancestor"));
                }
            }
            Err(error) => return Err(Failure::Io(error)),
        }
    }
}
