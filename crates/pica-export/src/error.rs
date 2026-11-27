//! Errors of the export pipeline.

use thiserror::Error;

/// Why an export failed.
#[derive(Debug, Error)]
pub enum ExportError {
    /// No usable `pandoc` executable was found.
    #[error("pandoc executable not found")]
    PandocNotFound,
    /// The `pandoc` executable is older than 3.0 or did not report a version.
    #[error("unsupported pandoc version: {found}")]
    UnsupportedVersion {
        /// The version (or first output line) that was found.
        found: String,
    },
    /// PDF output was requested without a PDF engine.
    #[error("no PDF engine selected or available")]
    NoPdfEngine,
    /// A Mermaid block could not be parsed, laid out or rasterized.
    #[error("Mermaid diagram {index} could not be rendered: {message}")]
    Mermaid {
        /// Zero-based index among Mermaid blocks in CST order.
        index: usize,
        /// The renderer's structured diagnostic.
        message: String,
    },
    /// Pandoc did not finish within the time limit and was killed.
    #[error("pandoc timed out")]
    Timeout,
    /// The export was cancelled and pandoc was killed.
    #[error("export cancelled")]
    Cancelled,
    /// Pandoc exited unsuccessfully.
    #[error("pandoc failed (status {status:?}): {stderr}")]
    Failed {
        /// The exit code, `None` when pandoc was terminated by a signal.
        status: Option<i32>,
        /// The first 64 KiB of pandoc's standard error.
        stderr: String,
    },
    /// The chosen output directory exists and is not empty (or is a file);
    /// exporting there would merge into or overwrite it.
    #[error("{} already exists; choose a new name", path.display())]
    OutputExists {
        /// The path that is in the way.
        path: std::path::PathBuf,
    },
    /// An I/O operation failed.
    #[error("{context}: {source}")]
    Io {
        /// What was being done.
        context: String,
        /// The underlying error.
        #[source]
        source: std::io::Error,
    },
}

impl ExportError {
    /// Wraps an I/O error with a description of the operation.
    pub(crate) fn io(context: impl Into<String>, source: std::io::Error) -> Self {
        Self::Io {
            context: context.into(),
            source,
        }
    }

    /// An `Io` error for an argument that cannot be passed to pandoc.
    pub(crate) fn invalid_argument(message: impl Into<String>) -> Self {
        let message = message.into();
        Self::io(
            "invalid pandoc argument",
            std::io::Error::new(std::io::ErrorKind::InvalidInput, message),
        )
    }
}
