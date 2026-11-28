//! The machine an export runs on: the bundled runtime and the processes that
//! use it.
//!
//! [`ExportEnvironment`] is the seam between the export pipeline and the
//! outside world. [`BundledEnvironment`] is the real thing; front ends and
//! tests can substitute a fake that never starts a process.

use std::path::PathBuf;

use crate::error::ExportError;
use crate::pandoc::{ExportRequest, run_export};
use crate::runtime::{ExportRuntime, ReadyRuntime, RuntimeStatus};

/// Everything an export needs from the machine.
pub trait ExportEnvironment: Send + Sync {
    /// The health of the bundled runtime. The digests are computed once and
    /// cached, so call this from a background task.
    fn status(&self) -> RuntimeStatus;

    /// Verifies the runtime again, replacing the cached result (Retry).
    fn recheck(&self) -> RuntimeStatus;

    /// Runs one export with a ready runtime.
    ///
    /// # Errors
    ///
    /// See [`run_export`].
    fn run(&self, runtime: &ReadyRuntime, request: &ExportRequest<'_>) -> Result<(), ExportError>;
}

/// The real machine: the runtime installed with this copy of Pica.
#[derive(Clone, Debug)]
pub struct BundledEnvironment {
    runtime: ExportRuntime,
}

impl BundledEnvironment {
    /// The runtime next to the running executable.
    #[must_use]
    pub fn installed() -> Self {
        Self {
            runtime: ExportRuntime::installed(),
        }
    }

    /// A runtime at an explicit directory: for tests and the packaging
    /// checks, never for users.
    #[doc(hidden)]
    #[must_use]
    pub fn at(root: impl Into<PathBuf>) -> Self {
        Self {
            runtime: ExportRuntime::at(root),
        }
    }
}

impl ExportEnvironment for BundledEnvironment {
    fn status(&self) -> RuntimeStatus {
        self.runtime.status()
    }

    fn recheck(&self) -> RuntimeStatus {
        self.runtime.recheck()
    }

    fn run(&self, runtime: &ReadyRuntime, request: &ExportRequest<'_>) -> Result<(), ExportError> {
        run_export(runtime, request)
    }
}

/// Turns a runtime that is not ready into the error an export reports.
///
/// # Errors
///
/// [`ExportError::RuntimeUnavailable`] for every state but `Ready`.
pub fn require_ready(status: &RuntimeStatus) -> Result<&ReadyRuntime, ExportError> {
    status
        .ready()
        .ok_or_else(|| ExportError::RuntimeUnavailable {
            detail: status.problem().unwrap_or("unknown").to_owned(),
        })
}
