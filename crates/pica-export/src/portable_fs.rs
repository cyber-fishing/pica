//! Staging-directory lifecycle and output-path validation helpers for portable
//! directory exports and static sites.

use std::path::Path;

use pica_media::{mark_process_start, sweep_stale_staging};
use tempfile::TempDir;

use crate::error::ExportError;
use crate::portable::STAGING_PREFIX;

/// Creates a staging directory beside `output` after sweeping stale staging
/// directories left by crashed processes.
pub(crate) fn create_staging_dir(
    output: &Path,
    create_parent: bool,
) -> Result<TempDir, ExportError> {
    let parent = output
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if create_parent {
        std::fs::create_dir_all(parent)
            .map_err(|error| ExportError::io("creating output parent directory", error))?;
    }
    mark_process_start();
    sweep_stale_staging(parent, &is_export_staging);
    tempfile::Builder::new()
        .prefix(STAGING_PREFIX)
        .tempdir_in(parent)
        .map_err(|error| ExportError::io("creating the staging directory", error))
}

/// A staging directory this module creates next to an output: the prefix plus
/// the six random characters `tempfile` appends.
fn is_export_staging(name: &str) -> bool {
    name.strip_prefix(STAGING_PREFIX).is_some_and(|rest| {
        rest.len() == 6 && rest.bytes().all(|byte| byte.is_ascii_alphanumeric())
    })
}

/// A plain, single-component file name.
pub(crate) fn validate_file_name(name: &str) -> Result<(), ExportError> {
    let plain = !name.is_empty()
        && name.len() <= 255
        && !name.contains(['/', '\\', '\0'])
        && !name.chars().any(char::is_control)
        && !matches!(name, "." | "..");
    if plain {
        Ok(())
    } else {
        Err(ExportError::invalid_argument(
            "the document file name must be a plain file name",
        ))
    }
}

/// The output may be absent or an empty directory; anything else would be
/// merged into or overwritten.
///
/// # Errors
///
/// [`ExportError::OutputExists`] for a file or a non-empty directory, or the
/// I/O error of inspecting it.
pub fn ensure_free(output: &Path) -> Result<(), ExportError> {
    match std::fs::symlink_metadata(output) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(ExportError::io("inspecting the output directory", error)),
        Ok(metadata) if metadata.is_dir() => {
            let empty = std::fs::read_dir(output)
                .map_err(|error| ExportError::io("inspecting the output directory", error))?
                .next()
                .is_none();
            if empty {
                Ok(())
            } else {
                Err(ExportError::OutputExists {
                    path: output.to_path_buf(),
                })
            }
        }
        Ok(_) => Err(ExportError::OutputExists {
            path: output.to_path_buf(),
        }),
    }
}

/// Moves the finished stage to `output`, replacing only an empty directory.
pub(crate) fn publish(stage: &Path, output: &Path) -> Result<(), ExportError> {
    ensure_free(output)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(stage, std::fs::Permissions::from_mode(0o755))
            .map_err(|error| ExportError::io("setting the output permissions", error))?;
    }
    if output.is_dir() {
        std::fs::remove_dir(output)
            .map_err(|error| ExportError::io("replacing the empty output directory", error))?;
    }
    std::fs::rename(stage, output).map_err(|error| {
        ExportError::io(format!("moving the export to {}", output.display()), error)
    })
}

pub(crate) fn directory_size(directory: &Path) -> Result<u64, ExportError> {
    let io = |error| ExportError::io("measuring the export", error);
    let mut total = 0;
    for entry in std::fs::read_dir(directory).map_err(io)? {
        let entry = entry.map_err(io)?;
        let metadata = entry.metadata().map_err(io)?;
        total += if metadata.is_dir() {
            directory_size(&entry.path())?
        } else {
            metadata.len()
        };
    }
    Ok(total)
}
