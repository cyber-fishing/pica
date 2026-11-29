//! Errors of the export pipeline.

use thiserror::Error;

/// Why an export failed.
#[derive(Debug, Error)]
pub enum ExportError {
    /// The bundled export runtime is missing, damaged or not the version this
    /// Pica build pins. Nothing else is ever tried in its place.
    #[error("the bundled export runtime is unusable: {detail}")]
    RuntimeUnavailable {
        /// What is wrong with it.
        detail: String,
    },
    /// A Mermaid block could not be parsed, laid out or rasterized.
    #[error("Mermaid diagram {index} could not be rendered: {message}")]
    Mermaid {
        /// Zero-based index among Mermaid blocks in CST order.
        index: usize,
        /// The renderer's structured diagnostic.
        message: String,
    },
    /// The export did not finish within the time limit and was killed.
    #[error("the export timed out")]
    Timeout,
    /// The export was cancelled and its processes were killed.
    #[error("export cancelled")]
    Cancelled,
    /// A bundled tool exited unsuccessfully.
    #[error("{tool} failed (status {status:?}): {stderr}")]
    Failed {
        /// Which program failed: `pandoc` or `typst`.
        tool: &'static str,
        /// The exit code, `None` when the tool was terminated by a signal.
        status: Option<i32>,
        /// The first 64 KiB of the tool's standard error.
        stderr: String,
    },
    /// The chosen output directory exists and is not empty (or is a file);
    /// exporting there would merge into or overwrite it.
    #[error("{} already exists; choose a new name", path.display())]
    OutputExists {
        /// The path that is in the way.
        path: std::path::PathBuf,
    },
    /// The chosen site output folder cannot be used even though it may be
    /// empty: it is the workspace or holds it.
    #[error("cannot export the site to {}: {reason}", path.display())]
    SiteOutput {
        /// The chosen folder.
        path: std::path::PathBuf,
        /// Why it is refused.
        reason: &'static str,
    },
    /// The marked site folder holds files Pica did not write (or a `.git`),
    /// so replacing it would destroy them.
    #[error(
        "{} holds files Pica did not generate ({entries}); move them out or choose another folder",
        path.display()
    )]
    SiteOutputModified {
        /// The chosen folder.
        path: std::path::PathBuf,
        /// A few of the unknown entries, ready to show.
        entries: String,
    },
    /// `.pica-site.toml` is corrupt or has a shape Pica does not know; nothing
    /// is published rather than everything.
    #[error("{} cannot be read, so no site is built: {reason}", path.display())]
    SiteConfig {
        /// The workspace-relative file.
        path: std::path::PathBuf,
        /// What is wrong with it.
        reason: String,
    },
    /// A strict site export found links or resources that would be broken.
    #[error("the site has {count} broken link(s) or missing resource(s); first: {first}")]
    SiteBroken {
        /// How many problems there are.
        count: usize,
        /// The first one, as `page: target`.
        first: String,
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
    /// A [`ExportError::SiteOutputModified`] naming the first few `unknown`
    /// entries.
    pub(crate) fn site_output_modified(path: &std::path::Path, unknown: &[String]) -> Self {
        const SHOWN: usize = 3;
        let mut entries = unknown
            .iter()
            .take(SHOWN)
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(", ");
        if unknown.len() > SHOWN {
            entries.push_str(&format!(" and {} more", unknown.len() - SHOWN));
        }
        Self::SiteOutputModified {
            path: path.to_path_buf(),
            entries,
        }
    }

    /// Wraps an I/O error with a description of the operation.
    pub(crate) fn io(context: impl Into<String>, source: std::io::Error) -> Self {
        Self::Io {
            context: context.into(),
            source,
        }
    }

    /// An `Io` error for an argument that cannot be passed to a converter.
    pub(crate) fn invalid_argument(message: impl Into<String>) -> Self {
        let message = message.into();
        Self::io(
            "invalid converter argument",
            std::io::Error::new(std::io::ErrorKind::InvalidInput, message),
        )
    }
}
