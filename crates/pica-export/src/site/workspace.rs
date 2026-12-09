//! Collecting the pages of a workspace: the files its tree lists.

use std::collections::HashSet;

use pica_buffer::BufferMetadata;
use pica_markdown::{DialectFlags, SyntaxTree};
use pica_workspace::{SiteVisibility, WorkspaceError, WorkspaceSession};

use super::SitePage;
use crate::error::ExportError;
use crate::pandoc::CancelToken;

/// Every Markdown file the workspace tree lists (so `.gitignore`, hidden files
/// and `.pica-*` are respected), read from disk and parsed with the one
/// `pica-markdown` parser.
///
/// # Errors
///
/// A file that cannot be listed, read or decoded as UTF-8.
pub fn collect_pages(session: &WorkspaceSession) -> Result<Vec<SitePage>, ExportError> {
    collect_pages_cancellable(session, &CancelToken::default())
}

/// Reads and parses saved site pages, checking for cancellation between files.
///
/// # Errors
/// [`ExportError::Cancelled`] or the same source errors as [`collect_pages`].
pub fn collect_pages_cancellable(
    session: &WorkspaceSession,
    cancel: &CancelToken,
) -> Result<Vec<SitePage>, ExportError> {
    if cancel.is_cancelled() {
        return Err(ExportError::Cancelled);
    }
    let files = session
        .markdown_files()
        .map_err(|error| ExportError::io("listing the workspace", std::io::Error::other(error)))?;
    files
        .iter()
        .map(|file| {
            if cancel.is_cancelled() {
                return Err(ExportError::Cancelled);
            }
            let absolute = session.absolute(file);
            let bytes = std::fs::read(&absolute).map_err(|error| {
                ExportError::io(format!("reading {}", absolute.display()), error)
            })?;
            SitePage::from_bytes_with_dialect(file.as_str(), &bytes, session.config().dialect)
        })
        .collect()
}

/// The documents `.pica-site.toml` keeps off the site.
///
/// # Errors
///
/// [`ExportError::SiteConfig`] when the file is corrupt or unknown, so that a
/// site is never built as if nothing were hidden; an I/O error otherwise.
pub fn collect_visibility(session: &WorkspaceSession) -> Result<SiteVisibility, ExportError> {
    session.site_visibility().map_err(|error| match error {
        WorkspaceError::InvalidSiteConfig { path, reason } => {
            ExportError::SiteConfig { path, reason }
        }
        other => ExportError::io("reading .pica-site.toml", std::io::Error::other(other)),
    })
}

/// Every file the workspace tree lists, as `/`-separated relative paths: what
/// a page may link to.
///
/// # Errors
///
/// A directory that cannot be listed.
pub fn collect_listed_files(session: &WorkspaceSession) -> Result<HashSet<String>, ExportError> {
    let files = session
        .listed_files()
        .map_err(|error| ExportError::io("listing the workspace", std::io::Error::other(error)))?;
    Ok(files.iter().map(|file| file.as_str().to_owned()).collect())
}

impl SitePage {
    /// Decodes and parses the bytes of one Markdown file with the Pica default
    /// dialect.
    ///
    /// # Errors
    ///
    /// Bytes that are not UTF-8.
    pub fn from_bytes(path: &str, bytes: &[u8]) -> Result<Self, ExportError> {
        Self::from_bytes_with_dialect(path, bytes, DialectFlags::pica())
    }

    /// Decodes and parses the bytes of one Markdown file with `dialect`.
    ///
    /// # Errors
    ///
    /// Bytes that are not UTF-8.
    pub fn from_bytes_with_dialect(
        path: &str,
        bytes: &[u8],
        dialect: DialectFlags,
    ) -> Result<Self, ExportError> {
        let (source, _) = BufferMetadata::decode(bytes).map_err(|error| {
            ExportError::io(
                format!("decoding {path}"),
                std::io::Error::new(std::io::ErrorKind::InvalidData, error.to_string()),
            )
        })?;
        let tree = SyntaxTree::parse(&source, dialect);
        Ok(Self {
            path: path.to_owned(),
            source,
            tree,
        })
    }
}

/// A fingerprint of everything that decides which pages the site leaves out:
/// the entries of `.pica-site.toml` and each Markdown page's front matter
/// verdict. Two equal fingerprints mean the same pages are published; compare
/// one taken at build time with one taken just before pushing.
///
/// # Errors
///
/// A corrupt visibility list or a directory that cannot be listed.
pub fn visibility_digest(session: &WorkspaceSession) -> Result<String, ExportError> {
    use sha2::{Digest as _, Sha256};

    let list = collect_visibility(session)?;
    let files = session
        .markdown_files()
        .map_err(|error| ExportError::io("listing the workspace", std::io::Error::other(error)))?;
    let mut hash = Sha256::new();
    for entry in list.entries() {
        hash.update(format!("list\t{entry}\n"));
    }
    for file in files {
        let verdict = session.front_matter_visibility(&file);
        hash.update(format!("page\t{}\t{verdict:?}\n", file.as_str()));
    }
    Ok(hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}
