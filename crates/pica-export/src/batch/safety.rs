//! Output directory safety guard and atomic staging publish for batch exports.
//!
//! Mirrors the strict containment rules of `site/output.rs`:
//! - Never allows exporting into the workspace root, inside the workspace, or
//!   into any parent/ancestor directory that contains the workspace.
//! - Refuses existing files and unfamiliar non-empty directories unless the
//!   target contains a valid `.pica-export-manifest.json` or `--overwrite` was
//!   explicitly supplied.
//! - Builds into a sibling staging directory and atomically swaps it into place,
//!   rolling back on any I/O failure so the existing output stays intact.

use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use crate::error::ExportError;
use crate::portable::publish;

use super::report::{BATCH_MANIFEST_FILE, BatchManifest};

/// What currently exists at the requested batch output directory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExistingBatchDir {
    /// Does not exist or is an empty directory.
    Free,
    /// Existing batch export directory marked by `.pica-export-manifest.json`.
    Manifest,
    /// Existing non-empty directory explicitly allowed via `--overwrite`.
    Overwrite,
}

/// Resolves `output` to an absolute path with symlinks resolved for the deepest
/// existing ancestor so workspace containment cannot be bypassed via symlinks.
pub(crate) fn resolve_target(output: &Path) -> Result<PathBuf, ExportError> {
    let absolute = std::path::absolute(output)
        .map_err(|error| ExportError::io("resolving the output directory", error))?;
    let mut missing = Vec::new();
    let mut existing = absolute.as_path();
    loop {
        match existing.canonicalize() {
            Ok(real) => {
                let mut resolved = real;
                resolved.extend(missing.iter().rev());
                return Ok(resolved);
            }
            Err(_) => {
                let Some(name) = existing.file_name() else {
                    return Ok(absolute);
                };
                if matches!(
                    Path::new(name).components().next(),
                    Some(Component::ParentDir)
                ) {
                    return Ok(absolute);
                }
                missing.push(name.to_owned());
                let Some(parent) = existing.parent() else {
                    return Ok(absolute);
                };
                existing = parent;
            }
        }
    }
}

/// Validates that `output` is safe to write for a workspace rooted at
/// `canonical_workspace`.
///
/// # Errors
///
/// Returns an [`ExportError`] if `output` is equal to, inside, or an ancestor of
/// `canonical_workspace`; if `output` is a regular file; or if `output` is a
/// non-empty unfamiliar directory without `overwrite`.
pub(crate) fn check_batch_output_dir(
    canonical_workspace: &Path,
    output: &Path,
    overwrite: bool,
) -> Result<ExistingBatchDir, ExportError> {
    let target = resolve_target(output)?;
    if target.starts_with(canonical_workspace) || canonical_workspace.starts_with(&target) {
        return Err(ExportError::io(
            format!("refused output directory {}", output.display()),
            std::io::Error::new(
                ErrorKind::PermissionDenied,
                "output directory must be outside the workspace and must not contain it",
            ),
        ));
    }

    match std::fs::symlink_metadata(&target) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(ExistingBatchDir::Free),
        Err(error) => Err(ExportError::io("inspecting the output directory", error)),
        Ok(metadata) if metadata.is_dir() => {
            let empty = std::fs::read_dir(&target)
                .map_err(|error| ExportError::io("inspecting the output directory", error))?
                .next()
                .is_none();
            if empty {
                return Ok(ExistingBatchDir::Free);
            }
            if has_valid_manifest(&target) {
                if std::fs::symlink_metadata(target.join(".git")).is_ok() {
                    return Err(ExportError::io(
                        format!("refused output directory {}", output.display()),
                        std::io::Error::new(
                            ErrorKind::PermissionDenied,
                            "output directory contains .git; choose another folder",
                        ),
                    ));
                }
                return Ok(ExistingBatchDir::Manifest);
            }
            if overwrite {
                if std::fs::symlink_metadata(target.join(".git")).is_ok() {
                    return Err(ExportError::io(
                        format!("refused output directory {}", output.display()),
                        std::io::Error::new(
                            ErrorKind::PermissionDenied,
                            "refused to overwrite a directory containing .git",
                        ),
                    ));
                }
                return Ok(ExistingBatchDir::Overwrite);
            }
            Err(ExportError::OutputExists {
                path: output.to_path_buf(),
            })
        }
        Ok(_) => Err(ExportError::OutputExists {
            path: output.to_path_buf(),
        }),
    }
}

fn has_valid_manifest(dir: &Path) -> bool {
    let manifest_path = dir.join(BATCH_MANIFEST_FILE);
    let Ok(meta) = std::fs::symlink_metadata(&manifest_path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    BatchManifest::load(dir).is_some()
}

/// Atomically moves `stage` into `output`.
///
/// For `ExistingBatchDir::Free`, delegates to [`publish`]. For existing
/// directories (`Manifest` or `Overwrite`), renames the old directory aside into
/// a sibling backup before moving `stage` into place, restoring the backup if
/// publishing fails.
pub(crate) fn publish_batch_stage(
    stage: &Path,
    output: &Path,
    existing: ExistingBatchDir,
) -> Result<(), ExportError> {
    if existing == ExistingBatchDir::Free {
        return publish(stage, output);
    }
    let parent = output
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let backup = tempfile::Builder::new()
        .prefix(".pica-export-old-")
        .tempdir_in(parent)
        .map_err(|error| ExportError::io("creating batch backup directory", error))?;
    // Remove the empty placeholder created by tempdir_in so rename works cross-platform.
    let backup_path = backup.path().to_path_buf();
    std::fs::remove_dir(&backup_path)
        .map_err(|error| ExportError::io("preparing batch backup slot", error))?;
    std::fs::rename(output, &backup_path)
        .map_err(|error| ExportError::io("moving previous export aside", error))?;
    if let Err(error) = publish(stage, output) {
        let _ = std::fs::rename(&backup_path, output);
        return Err(error);
    }
    // `backup` drops here and removes the superseded tree cleanly.
    Ok(())
}
