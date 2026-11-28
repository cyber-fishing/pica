//! The machine an export runs on: where `pandoc` is, which version it is and
//! which PDF engines exist.
//!
//! [`PandocEnvironment`] is the seam between the export pipeline and the
//! outside world. [`SystemEnvironment`] is the real thing; front ends and
//! tests can substitute a fake that never starts a process.

use std::path::Path;
use std::time::Duration;

use crate::error::ExportError;
use crate::pandoc::{
    ExportRequest, InvalidExecutable, PandocInfo, PandocLocation, PandocLocator, PdfEngine, probe,
    run_export, validate_executable,
};

/// The official page that explains how to install Pandoc. Pica never
/// downloads or runs an installer itself.
pub const PANDOC_INSTALL_URL: &str = "https://pandoc.org/installing.html";

/// Everything an export needs from the machine.
pub trait PandocEnvironment: Send + Sync {
    /// Finds the `pandoc` executable, preferring `configured` when it is valid.
    /// The path comes from user settings, never from the opened workspace.
    ///
    /// # Errors
    ///
    /// [`ExportError::PandocNotFound`] when there is none.
    fn locate(&self, configured: Option<&Path>) -> Result<PandocLocation, ExportError>;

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
    fn locate(&self, configured: Option<&Path>) -> Result<PandocLocation, ExportError> {
        let mut locator = self.locator.clone();
        if let Some(configured) = configured {
            locator.configured = Some(configured.to_path_buf());
        }
        locator.locate_detailed()
    }

    fn probe(&self, path: &Path, timeout: Duration) -> Result<PandocInfo, ExportError> {
        probe(path, timeout)
    }

    fn pdf_engines(&self) -> Vec<PdfEngine> {
        PdfEngine::available(std::env::var_os("PATH").unwrap_or_default().as_os_str())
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

/// A complete discovery/probe result, including diagnostics that the status
/// alone cannot show: the selected path/source and any skipped setting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PandocCheck {
    status: PandocStatus,
    location: Option<PandocLocation>,
    warning: Option<InvalidExecutable>,
}

impl PandocCheck {
    /// A status without discovery details, for custom state containers.
    #[must_use]
    pub fn from_status(status: PandocStatus) -> Self {
        Self {
            status,
            location: None,
            warning: None,
        }
    }

    /// Locates and probes pandoc, preserving its path and source on both
    /// success and probe failure. An invalid configured path falls through to
    /// the environment's later sources and is reported as a warning.
    #[must_use]
    pub fn check(
        environment: &dyn PandocEnvironment,
        configured: Option<&Path>,
        timeout: Duration,
    ) -> Self {
        let warning = configured
            .filter(|path| !path.as_os_str().is_empty())
            .and_then(|path| validate_executable(path).err());
        match environment.locate(configured) {
            Ok(location) => {
                let warning = location.ignored_configured.clone().or(warning);
                let status = match environment.probe(&location.path, timeout) {
                    Ok(info) => PandocStatus::Available(PandocReady {
                        info,
                        pdf_engines: environment.pdf_engines(),
                    }),
                    Err(ExportError::UnsupportedVersion { found }) => {
                        PandocStatus::Outdated { found }
                    }
                    Err(ExportError::Timeout) => PandocStatus::TimedOut,
                    Err(error) => PandocStatus::Failed {
                        message: error.to_string(),
                    },
                };
                Self {
                    status,
                    location: Some(location),
                    warning,
                }
            }
            Err(error) => Self {
                status: status_for_locate_error(error),
                location: None,
                warning,
            },
        }
    }

    /// The probe outcome used to decide whether export can start.
    #[must_use]
    pub const fn status(&self) -> &PandocStatus {
        &self.status
    }

    /// The executable selected before probing, if discovery found one.
    #[must_use]
    pub const fn location(&self) -> Option<&PandocLocation> {
        self.location.as_ref()
    }

    /// An invalid user setting that discovery skipped.
    #[must_use]
    pub const fn warning(&self) -> Option<&InvalidExecutable> {
        self.warning.as_ref()
    }

    /// Discards the presentation details and returns the probe status.
    #[must_use]
    pub fn into_status(self) -> PandocStatus {
        self.status
    }
}

fn status_for_locate_error(error: ExportError) -> PandocStatus {
    match error {
        ExportError::PandocNotFound => PandocStatus::NotFound,
        ExportError::UnsupportedVersion { found } => PandocStatus::Outdated { found },
        ExportError::Timeout => PandocStatus::TimedOut,
        error => PandocStatus::Failed {
            message: error.to_string(),
        },
    }
}

impl PandocStatus {
    /// Locates and probes pandoc without a configured override, then lists
    /// the PDF engines. Front ends that show discovery details use
    /// [`PandocCheck::check`].
    #[must_use]
    pub fn check(environment: &dyn PandocEnvironment, timeout: Duration) -> Self {
        PandocCheck::check(environment, None, timeout).into_status()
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
