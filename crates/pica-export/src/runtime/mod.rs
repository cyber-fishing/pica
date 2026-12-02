//! The bundled, locked export runtime: Pandoc, Typst, templates and fonts.
//!
//! The runtime is found in one place only, relative to the running
//! executable, and is used only after its manifest, files, digests and
//! versions check out. There is no environment variable, setting, `PATH`
//! search or user directory that changes this, and nothing is ever downloaded
//! at run time. Anything unexpected is a [`RuntimeStatus`] other than
//! `Ready`, and the export refuses to start (fail closed).

mod manifest;
pub(crate) mod sandbox;
mod verify;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

pub(crate) use manifest::{DATA_DIR, FONTS_DIR, RUNTIME_DIR};
pub use manifest::{PANDOC_VERSION, TYPST_VERSION};

/// An installed executable and the version it was verified to report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolInfo {
    /// The absolute path of the bundled executable.
    pub path: PathBuf,
    /// The version it reports, equal to the pinned one.
    pub version: String,
}

/// A runtime that passed every check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadyRuntime(Arc<ReadyRuntimeData>);

#[derive(Debug, PartialEq, Eq)]
struct ReadyRuntimeData {
    root: PathBuf,
    pandoc: ToolInfo,
    typst: ToolInfo,
    fingerprint: [u8; 32],
}

impl ReadyRuntime {
    /// A runtime that was never verified, for fake environments in tests.
    /// Nothing here starts a process; real runs use [`ExportRuntime`].
    #[doc(hidden)]
    #[must_use]
    pub fn for_tests(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        let tool = |name: &str, version: &str| ToolInfo {
            path: root.join("bin").join(name),
            version: version.to_owned(),
        };
        Self(Arc::new(ReadyRuntimeData {
            pandoc: tool("pandoc", PANDOC_VERSION),
            typst: tool("typst", TYPST_VERSION),
            root,
            fingerprint: [0; 32],
        }))
    }

    /// The bundled Pandoc.
    #[must_use]
    pub fn pandoc(&self) -> &ToolInfo {
        &self.0.pandoc
    }

    /// The bundled Typst, the only PDF engine.
    #[must_use]
    pub fn typst(&self) -> &ToolInfo {
        &self.0.typst
    }

    /// The runtime directory.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.0.root
    }

    pub(crate) fn fingerprint(&self) -> [u8; 32] {
        self.0.fingerprint
    }

    pub(crate) fn data_dir(&self) -> PathBuf {
        self.0.root.join(DATA_DIR)
    }

    pub(crate) fn fonts_dir(&self) -> PathBuf {
        self.0.root.join(FONTS_DIR)
    }
}

/// The health of the bundled runtime.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuntimeStatus {
    /// Versions and digests match this Pica build.
    Ready(ReadyRuntime),
    /// The runtime, or a file it lists, is not installed.
    Missing {
        /// What is absent.
        what: String,
    },
    /// A digest, file type, permission or unlisted file says the install is
    /// damaged.
    Corrupt {
        /// What is wrong.
        what: String,
    },
    /// The versions, schema or platform differ from the ones this Pica pins.
    Incompatible {
        /// What differs.
        what: String,
    },
}

impl RuntimeStatus {
    /// The ready runtime, when there is one.
    #[must_use]
    pub fn ready(&self) -> Option<&ReadyRuntime> {
        match self {
            Self::Ready(ready) => Some(ready),
            _ => None,
        }
    }

    /// The reason the runtime is unusable, for diagnostics.
    #[must_use]
    pub fn problem(&self) -> Option<&str> {
        match self {
            Self::Ready(_) => None,
            Self::Missing { what } | Self::Corrupt { what } | Self::Incompatible { what } => {
                Some(what)
            }
        }
    }
}

/// Where the runtime of an executable at `exe` lives, first match wins: the
/// macOS bundle's `Resources`, the Linux `bin` + `share/pica` installation,
/// then next to the executable for portable packages and development builds.
fn candidates(exe: &Path) -> Vec<PathBuf> {
    let Some(dir) = exe.parent() else {
        return Vec::new();
    };
    let mut found = Vec::new();
    if cfg!(target_os = "macos") {
        found.push(dir.join("../Resources").join(RUNTIME_DIR));
    }
    if cfg!(target_os = "linux") {
        found.push(dir.join("../share/pica").join(RUNTIME_DIR));
    }
    found.push(dir.join(RUNTIME_DIR));
    found
}

/// The first existing candidate; the first one when none exists, so the
/// resulting status names where the runtime was expected.
fn locate(exe: &Path) -> Option<PathBuf> {
    let all = candidates(exe);
    all.iter()
        .find(|candidate| candidate.is_dir())
        .or_else(|| all.first())
        .cloned()
}

/// The bundled export runtime of this installation, verified once and cached.
///
/// Cloning shares the cache. Verification hashes every installed file, so it
/// belongs on a background thread.
#[derive(Clone, Debug)]
pub struct ExportRuntime {
    root: Option<PathBuf>,
    cache: Arc<Mutex<Option<RuntimeStatus>>>,
}

impl ExportRuntime {
    /// The runtime next to the running executable. The same instance is
    /// returned for the whole process, so the digests are computed once.
    #[must_use]
    pub fn installed() -> Self {
        static INSTALLED: OnceLock<ExportRuntime> = OnceLock::new();
        INSTALLED
            .get_or_init(|| {
                let exe = std::env::current_exe().and_then(std::fs::canonicalize).ok();
                Self::new(exe.as_deref().and_then(locate))
            })
            .clone()
    }

    /// A runtime at an explicit directory. This is the test and packaging
    /// seam; no user-facing setting, flag or variable reaches it.
    #[doc(hidden)]
    #[must_use]
    pub fn at(root: impl Into<PathBuf>) -> Self {
        Self::new(Some(root.into()))
    }

    fn new(root: Option<PathBuf>) -> Self {
        Self {
            root,
            cache: Arc::default(),
        }
    }

    /// The cached status, verifying on first use.
    #[must_use]
    pub fn status(&self) -> RuntimeStatus {
        let Ok(mut cache) = self.cache.lock() else {
            return self.verify();
        };
        cache.get_or_insert_with(|| self.verify()).clone()
    }

    /// Verifies again and replaces the cached status (the Retry action).
    #[must_use]
    pub fn recheck(&self) -> RuntimeStatus {
        let status = self.verify();
        if let Ok(mut cache) = self.cache.lock() {
            *cache = Some(status.clone());
        }
        status
    }

    fn verify(&self) -> RuntimeStatus {
        match &self.root {
            Some(root) => verify::verify(root),
            None => RuntimeStatus::Missing {
                what: RUNTIME_DIR.to_owned(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_runtime_uses_only_fixed_installation_relative_locations() {
        let exe = Path::new("/opt/pica/bin/pica");
        let found = candidates(exe);
        assert_eq!(
            found.last().unwrap(),
            Path::new("/opt/pica/bin/export-runtime")
        );
        if cfg!(target_os = "macos") {
            assert_eq!(
                found.first().unwrap(),
                Path::new("/opt/pica/bin/../Resources/export-runtime")
            );
        }
        if cfg!(target_os = "linux") {
            assert_eq!(
                found.first().unwrap(),
                Path::new("/opt/pica/bin/../share/pica/export-runtime")
            );
            assert_eq!(
                found.last().unwrap(),
                &exe.parent().unwrap().join("export-runtime")
            );
        } else {
            assert!(
                found
                    .iter()
                    .all(|path| path.starts_with(exe.parent().unwrap()))
            );
        }
    }

    #[test]
    fn a_missing_runtime_is_reported_not_guessed() {
        let dir = tempfile::tempdir().unwrap();
        let status = ExportRuntime::at(dir.path().join("export-runtime")).status();
        assert!(
            matches!(status, RuntimeStatus::Missing { .. }),
            "{status:?}"
        );
        assert!(matches!(
            ExportRuntime::new(None).status(),
            RuntimeStatus::Missing { .. }
        ));
    }
}
