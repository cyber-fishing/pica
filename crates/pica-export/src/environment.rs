//! The machine an export runs on: where `pandoc` is, which version it is and
//! which PDF engines exist.
//!
//! [`PandocEnvironment`] is the seam between the export pipeline and the
//! outside world. [`SystemEnvironment`] is the real thing; front ends and
//! tests can substitute a fake that never starts a process.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::error::ExportError;
use crate::pandoc::{ExportRequest, PandocInfo, PandocLocator, PdfEngine, probe, run_export};

/// The official page that explains how to install Pandoc. Pica never
/// downloads or runs an installer itself.
pub const PANDOC_INSTALL_URL: &str = "https://pandoc.org/installing.html";

/// Everything an export needs from the machine.
pub trait PandocEnvironment: Send + Sync {
    /// Finds the `pandoc` executable.
    ///
    /// # Errors
    ///
    /// [`ExportError::PandocNotFound`] when there is none.
    fn locate(&self) -> Result<PathBuf, ExportError>;

    /// Runs `pandoc --version` on `path` and checks it is pandoc 3 or newer.
    ///
    /// # Errors
    ///
    /// See [`probe`].
    fn probe(&self, path: &Path, timeout: Duration) -> Result<PandocInfo, ExportError>;

    /// The PDF engines that are installed, in order of preference.
    fn pdf_engines(&self) -> Vec<PdfEngine>;

    /// Runs one export.
    ///
    /// # Errors
    ///
    /// See [`run_export`].
    fn run(&self, pandoc: &PandocInfo, request: &ExportRequest<'_>) -> Result<(), ExportError>;
}

/// The real machine: a [`PandocLocator`], the `PATH` and real processes.
#[derive(Clone, Debug, Default)]
pub struct SystemEnvironment {
    locator: PandocLocator,
}

impl SystemEnvironment {
    /// An environment that looks for `pandoc` the way `locator` says.
    #[must_use]
    pub fn new(locator: PandocLocator) -> Self {
        Self { locator }
    }
}

impl PandocEnvironment for SystemEnvironment {
    fn locate(&self) -> Result<PathBuf, ExportError> {
        self.locator.locate()
    }

    fn probe(&self, path: &Path, timeout: Duration) -> Result<PandocInfo, ExportError> {
        probe(path, timeout)
    }

    fn pdf_engines(&self) -> Vec<PdfEngine> {
        std::env::var_os("PATH").map_or_else(Vec::new, |path| PdfEngine::available(&path))
    }

    fn run(&self, pandoc: &PandocInfo, request: &ExportRequest<'_>) -> Result<(), ExportError> {
        run_export(pandoc, request)
    }
}

/// A usable pandoc and what goes with it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PandocReady {
    /// The executable and its version.
    pub info: PandocInfo,
    /// The installed PDF engines, in order of preference; empty when PDF
    /// output is not possible.
    pub pdf_engines: Vec<PdfEngine>,
}

/// The outcome of checking for pandoc.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PandocStatus {
    /// Pandoc 3 or newer is installed.
    Available(PandocReady),
    /// No pandoc executable was found.
    NotFound,
    /// Pandoc is older than 3.0, or did not report a version.
    Outdated {
        /// The version, or the first line of output, that was found.
        found: String,
    },
    /// Pandoc did not answer `--version` in time.
    TimedOut,
    /// Pandoc exists but could not be started.
    Failed {
        /// The system's description of the failure.
        message: String,
    },
}

impl PandocStatus {
    /// Locates and probes pandoc, then lists the PDF engines.
    #[must_use]
    pub fn check(environment: &dyn PandocEnvironment, timeout: Duration) -> Self {
        let outcome = environment
            .locate()
            .and_then(|path| environment.probe(&path, timeout));
        match outcome {
            Ok(info) => Self::Available(PandocReady {
                info,
                pdf_engines: environment.pdf_engines(),
            }),
            Err(ExportError::PandocNotFound) => Self::NotFound,
            Err(ExportError::UnsupportedVersion { found }) => Self::Outdated { found },
            Err(ExportError::Timeout) => Self::TimedOut,
            Err(error) => Self::Failed {
                message: error.to_string(),
            },
        }
    }

    /// The ready pandoc, when there is one.
    #[must_use]
    pub fn ready(&self) -> Option<&PandocReady> {
        match self {
            Self::Available(ready) => Some(ready),
            _ => None,
        }
    }
}
