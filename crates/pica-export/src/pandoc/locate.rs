//! Finding the `pandoc` executable. No shell and no `which` are involved.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use crate::error::ExportError;

/// The name of the executable searched for in `PATH`.
const PANDOC_NAME: &str = "pandoc";
/// The environment variable that names the executable.
const PANDOC_ENV: &str = "PANDOC";

/// Where to look for `pandoc`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PandocLocator {
    /// An explicitly configured path; it wins over everything else.
    pub configured: Option<PathBuf>,
}

impl PandocLocator {
    /// Finds `pandoc`: the configured path, else the `PANDOC` environment
    /// variable, else a search of `PATH`.
    ///
    /// A configured path or `PANDOC` value that is not an executable file is
    /// an error and does not fall through to the next source, so a typo is
    /// never masked by a different installation.
    ///
    /// # Errors
    ///
    /// [`ExportError::PandocNotFound`] when no source yields an executable
    /// file.
    pub fn locate(&self) -> Result<PathBuf, ExportError> {
        self.locate_with(
            std::env::var_os(PANDOC_ENV).as_deref(),
            std::env::var_os("PATH").as_deref(),
        )
    }

    /// Like [`locate`](Self::locate) with the environment passed in:
    /// `pandoc_env` is the value of `PANDOC` and `search_path` that of `PATH`.
    /// An empty `pandoc_env` counts as unset.
    ///
    /// # Errors
    ///
    /// [`ExportError::PandocNotFound`] when no source yields an executable
    /// file.
    pub fn locate_with(
        &self,
        pandoc_env: Option<&OsStr>,
        search_path: Option<&OsStr>,
    ) -> Result<PathBuf, ExportError> {
        if let Some(path) = &self.configured {
            return checked(path);
        }
        if let Some(value) = pandoc_env.filter(|value| !value.is_empty()) {
            return checked(Path::new(value));
        }
        search_path
            .and_then(|search_path| find_in_path(PANDOC_NAME, search_path))
            .ok_or(ExportError::PandocNotFound)
    }
}

fn checked(path: &Path) -> Result<PathBuf, ExportError> {
    if is_executable_file(path) {
        Ok(path.to_path_buf())
    } else {
        Err(ExportError::PandocNotFound)
    }
}

/// Searches the directories of a `PATH`-style list for an executable file
/// called `name`.
pub(crate) fn find_in_path(name: &str, search_path: &OsStr) -> Option<PathBuf> {
    let file_name: OsString = format!("{name}{}", std::env::consts::EXE_SUFFIX).into();
    std::env::split_paths(search_path)
        .filter(|dir| !dir.as_os_str().is_empty())
        .map(|dir| dir.join(&file_name))
        .find(|candidate| is_executable_file(candidate))
}

#[cfg(unix)]
fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable_file(path: &Path) -> bool {
    path.is_file()
}
