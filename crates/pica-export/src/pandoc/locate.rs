//! Finding the `pandoc` executable. No shell and no `which` are involved.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use crate::error::ExportError;

/// The name of the executable searched for in `PATH`.
const PANDOC_NAME: &str = "pandoc";
/// The environment variable that names the executable.
const PANDOC_ENV: &str = "PANDOC";

/// Which discovery source supplied an executable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PandocSource {
    /// The user-level `export.pandoc_path` setting.
    Setting,
    /// The `PANDOC` environment variable.
    Environment,
    /// The process `PATH`.
    Path,
    /// A documented user-level or platform fallback directory.
    Fallback,
}

/// Why an explicitly selected executable cannot be used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecutableProblem {
    /// The path does not exist or cannot be found.
    Missing,
    /// The path exists but is not a regular file.
    NotFile,
    /// The regular file does not have an executable permission bit.
    NotExecutable,
    /// The operating system did not allow the path to be inspected.
    Inaccessible,
}

impl ExecutableProblem {
    /// A stable English reason suitable for settings validation errors.
    #[must_use]
    pub const fn reason(self) -> &'static str {
        match self {
            Self::Missing => "file does not exist",
            Self::NotFile => "path is not a regular file",
            Self::NotExecutable => "file is not executable",
            Self::Inaccessible => "file cannot be inspected",
        }
    }
}

/// An invalid user-selected path and the reason it was rejected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvalidExecutable {
    /// The rejected path.
    pub path: PathBuf,
    /// What is wrong with it.
    pub problem: ExecutableProblem,
}

/// Validates that `path` is an existing executable regular file.
///
/// # Errors
///
/// Returns the exact path and validation failure; no process is started.
pub fn validate_executable(path: &Path) -> Result<(), InvalidExecutable> {
    let invalid = |problem| InvalidExecutable {
        path: path.to_path_buf(),
        problem,
    };
    let metadata = std::fs::metadata(path).map_err(|error| {
        invalid(if error.kind() == std::io::ErrorKind::NotFound {
            ExecutableProblem::Missing
        } else {
            ExecutableProblem::Inaccessible
        })
    })?;
    if !metadata.is_file() {
        return Err(invalid(ExecutableProblem::NotFile));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if metadata.permissions().mode() & 0o111 == 0 {
            return Err(invalid(ExecutableProblem::NotExecutable));
        }
    }
    Ok(())
}

/// A located executable, its source, and an invalid setting that was skipped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PandocLocation {
    /// The executable to pass directly as `argv[0]`.
    pub path: PathBuf,
    /// How it was found.
    pub source: PandocSource,
    /// A configured path that failed validation before a later source worked.
    pub ignored_configured: Option<InvalidExecutable>,
}

impl PandocLocation {
    /// A location without a skipped setting, useful to custom environments.
    #[must_use]
    pub fn new(path: PathBuf, source: PandocSource) -> Self {
        Self {
            path,
            source,
            ignored_configured: None,
        }
    }
}

/// Directories searched after `PATH`, because an application started from
/// Finder, the Dock or a desktop launcher gets a minimal `PATH` that lacks the
/// places package managers install to. User-level `~/.local/bin`, `~/bin`,
/// `~/.cabal/bin` and `~/.ghcup/bin` precede the platform directories.
///
/// They apply to `pandoc` itself, to the PDF engines, and to the `PATH` of the
/// pandoc process, so pandoc finds the engine the same way Pica did.
#[must_use]
pub fn fallback_dirs() -> Vec<PathBuf> {
    fallback_dirs_for_home(std::env::var_os("HOME").as_deref())
}

/// [`fallback_dirs`] with an explicit home directory for deterministic tests.
#[doc(hidden)]
#[must_use]
pub fn fallback_dirs_for_home(home: Option<&OsStr>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if cfg!(unix)
        && let Some(home) = home.filter(|home| !home.is_empty())
    {
        let home = PathBuf::from(home);
        dirs.extend([
            home.join(".local/bin"),
            home.join("bin"),
            home.join(".cabal/bin"),
            home.join(".ghcup/bin"),
        ]);
    }
    let platform: &[&str] = if cfg!(target_os = "macos") {
        &["/opt/homebrew/bin", "/usr/local/bin", "/Library/TeX/texbin"]
    } else if cfg!(unix) {
        &["/usr/local/bin", "/usr/bin"]
    } else {
        &[]
    };
    dirs.extend(platform.iter().map(PathBuf::from));
    dirs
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
    /// An explicitly configured path; it wins over everything else when valid.
    pub configured: Option<PathBuf>,
}

impl PandocLocator {
    /// Finds `pandoc`: a valid configured path, else `PANDOC`, `PATH`, and
    /// [`fallback_dirs`], in that order.
    ///
    /// An invalid configured path is skipped and remembered in the detailed
    /// result. An invalid `PANDOC` remains an explicit error rather than being
    /// silently masked by another installation.
    ///
    /// # Errors
    ///
    /// [`ExportError::PandocNotFound`] when no source yields an executable
    /// file or an explicitly supplied `PANDOC` path is invalid.
    pub fn locate(&self) -> Result<PathBuf, ExportError> {
        self.locate_detailed().map(|location| location.path)
    }

    /// Like [`locate`](Self::locate), preserving the source and skipped setting.
    ///
    /// # Errors
    ///
    /// See [`locate`](Self::locate).
    pub fn locate_detailed(&self) -> Result<PandocLocation, ExportError> {
        self.locate_detailed_with(
            std::env::var_os(PANDOC_ENV).as_deref(),
            std::env::var_os("PATH").as_deref(),
        )
    }

    /// Like [`locate`](Self::locate) with the environment passed in.
    ///
    /// # Errors
    ///
    /// See [`locate`](Self::locate).
    pub fn locate_with(
        &self,
        pandoc_env: Option<&OsStr>,
        search_path: Option<&OsStr>,
    ) -> Result<PathBuf, ExportError> {
        self.locate_detailed_with(pandoc_env, search_path)
            .map(|location| location.path)
    }

    /// Like [`locate_with`](Self::locate_with), preserving discovery details.
    ///
    /// # Errors
    ///
    /// See [`locate`](Self::locate).
    pub fn locate_detailed_with(
        &self,
        pandoc_env: Option<&OsStr>,
        search_path: Option<&OsStr>,
    ) -> Result<PandocLocation, ExportError> {
        self.locate_detailed_with_fallback_dirs(pandoc_env, search_path, &fallback_dirs())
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
        self.locate_detailed_with_fallback_dirs(pandoc_env, search_path, fallback_dirs)
            .map(|location| location.path)
    }

    /// Detailed discovery with an explicit environment and fallback list.
    #[doc(hidden)]
    pub fn locate_detailed_with_fallback_dirs(
        &self,
        pandoc_env: Option<&OsStr>,
        search_path: Option<&OsStr>,
        fallback_dirs: &[PathBuf],
    ) -> Result<PandocLocation, ExportError> {
        let mut ignored_configured = None;
        if let Some(path) = self
            .configured
            .as_deref()
            .filter(|path| !path.as_os_str().is_empty())
        {
            match validate_executable(path) {
                Ok(()) => {
                    return Ok(PandocLocation::new(
                        path.to_path_buf(),
                        PandocSource::Setting,
                    ));
                }
                Err(invalid) => ignored_configured = Some(invalid),
            }
        }
        let located = |path, source| PandocLocation {
            path,
            source,
            ignored_configured: ignored_configured.clone(),
        };
        if let Some(value) = pandoc_env.filter(|value| !value.is_empty()) {
            return checked(Path::new(value)).map(|path| located(path, PandocSource::Environment));
        }
        if let Some(path) = search_path.and_then(|path| find_in_path(PANDOC_NAME, path)) {
            return Ok(located(path, PandocSource::Path));
        }
        let file_name: OsString = format!("{PANDOC_NAME}{}", std::env::consts::EXE_SUFFIX).into();
        for directory in fallback_dirs {
            let candidate = directory.join(&file_name);
            if validate_executable(&candidate).is_ok() {
                return Ok(located(candidate, PandocSource::Fallback));
            }
        }
        Err(ExportError::PandocNotFound)
    }
}

fn checked(path: &Path) -> Result<PathBuf, ExportError> {
    if validate_executable(path).is_ok() {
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
        .find(|candidate| validate_executable(candidate).is_ok())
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
    fn the_fallback_list_contains_user_and_platform_directories() {
        let home = Path::new(if cfg!(windows) {
            "C:\\Users\\test"
        } else {
            "/home/test"
        });
        let dirs = fallback_dirs_for_home(Some(home.as_os_str()));
        if cfg!(unix) {
            assert_eq!(
                &dirs[..4],
                [
                    home.join(".local/bin"),
                    home.join("bin"),
                    home.join(".cabal/bin"),
                    home.join(".ghcup/bin"),
                ]
            );
        }
        if cfg!(unix) {
            assert!(dirs.contains(&PathBuf::from("/usr/local/bin")));
        }
        if cfg!(target_os = "macos") {
            assert!(dirs.contains(&PathBuf::from("/Library/TeX/texbin")));
        }
    }
}
