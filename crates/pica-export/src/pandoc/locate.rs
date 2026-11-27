//! Finding the `pandoc` executable. No shell and no `which` are involved.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use crate::error::ExportError;

/// The name of the executable searched for in `PATH`.
const PANDOC_NAME: &str = "pandoc";
/// The environment variable that names the executable.
const PANDOC_ENV: &str = "PANDOC";

/// Directories searched after `PATH`, because an application started from
/// Finder, the Dock or a desktop launcher gets a minimal `PATH` that lacks the
/// places package managers install to:
///
/// - macOS: `/opt/homebrew/bin` (Homebrew on Apple silicon), `/usr/local/bin`
///   (Homebrew on Intel, pandoc's own installer) and `/Library/TeX/texbin`
///   (MacTeX, BasicTeX);
/// - other Unix: `/usr/local/bin` and `/usr/bin`;
/// - Windows: none.
///
/// They apply to `pandoc` itself, to the PDF engines, and to the `PATH` of the
/// pandoc process, so pandoc finds the engine the same way Pica did.
#[must_use]
pub fn fallback_dirs() -> Vec<PathBuf> {
    let dirs: &[&str] = if cfg!(target_os = "macos") {
        &["/opt/homebrew/bin", "/usr/local/bin", "/Library/TeX/texbin"]
    } else if cfg!(unix) {
        &["/usr/local/bin", "/usr/bin"]
    } else {
        &[]
    };
    dirs.iter().map(PathBuf::from).collect()
}

/// `path` (a `PATH`-style list) followed by the directories of `extra` that
/// it does not already contain.
#[must_use]
pub(crate) fn extend_path(path: Option<&OsStr>, extra: &[PathBuf]) -> OsString {
    let mut dirs: Vec<PathBuf> = path
        .map(|path| std::env::split_paths(path).collect())
        .unwrap_or_default();
    for dir in extra {
        if !dirs.contains(dir) {
            dirs.push(dir.clone());
        }
    }
    std::env::join_paths(dirs).unwrap_or_else(|_| path.unwrap_or_default().to_owned())
}

/// `path` extended with [`fallback_dirs`].
pub(crate) fn with_fallback_dirs(path: Option<&OsStr>) -> OsString {
    extend_path(path, &fallback_dirs())
}

/// Where to look for `pandoc`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PandocLocator {
    /// An explicitly configured path; it wins over everything else.
    pub configured: Option<PathBuf>,
}

impl PandocLocator {
    /// Finds `pandoc`: the configured path, else the `PANDOC` environment
    /// variable, else a search of `PATH` followed by [`fallback_dirs`].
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
        self.locate_with_fallback_dirs(pandoc_env, search_path, &fallback_dirs())
    }

    /// Like [`locate_with`](Self::locate_with), with an explicit fallback list.
    /// This keeps discovery tests independent of tools installed on the host.
    #[doc(hidden)]
    pub fn locate_with_fallback_dirs(
        &self,
        pandoc_env: Option<&OsStr>,
        search_path: Option<&OsStr>,
        fallback_dirs: &[PathBuf],
    ) -> Result<PathBuf, ExportError> {
        if let Some(path) = &self.configured {
            return checked(path);
        }
        if let Some(value) = pandoc_env.filter(|value| !value.is_empty()) {
            return checked(Path::new(value));
        }
        find_in_path(PANDOC_NAME, &extend_path(search_path, fallback_dirs))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn executable(dir: &Path, name: &str) {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        std::fs::write(&path, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn extending_a_path_keeps_its_order_and_skips_duplicates() {
        let joined = extend_path(
            Some(OsStr::new("/a:/b")),
            &[PathBuf::from("/b"), PathBuf::from("/c")],
        );
        let dirs: Vec<PathBuf> = std::env::split_paths(&joined).collect();
        assert_eq!(dirs, [Path::new("/a"), Path::new("/b"), Path::new("/c")]);
        assert_eq!(
            std::env::split_paths(&extend_path(None, &[PathBuf::from("/c")])).count(),
            1
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_minimal_path_still_finds_tools_in_the_extra_directories() {
        let minimal = tempfile::tempdir().unwrap();
        let installed = tempfile::tempdir().unwrap();
        executable(installed.path(), "pandoc");
        let search = extend_path(
            Some(minimal.path().as_os_str()),
            &[installed.path().to_path_buf()],
        );
        assert_eq!(
            find_in_path("pandoc", &search),
            Some(installed.path().join("pandoc"))
        );
        assert_eq!(find_in_path("pandoc", minimal.path().as_os_str()), None);
    }

    #[test]
    fn the_fallback_list_is_documented_platform_directories() {
        let dirs = fallback_dirs();
        assert!(dirs.contains(&PathBuf::from("/usr/local/bin")));
        if cfg!(target_os = "macos") {
            assert!(dirs.contains(&PathBuf::from("/Library/TeX/texbin")));
        }
    }
}
