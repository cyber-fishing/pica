//! Collecting the pages of a workspace: the files its tree lists.

use std::collections::HashSet;

use pica_buffer::BufferMetadata;
use pica_markdown::{DialectFlags, SyntaxTree};
use pica_workspace::{SiteVisibility, WorkspaceError, WorkspaceSession};

use super::SitePage;
use crate::error::ExportError;

/// Every Markdown file the workspace tree lists (so `.gitignore`, hidden files
/// and `.pica-*` are respected), read from disk and parsed with the one
/// `pica-markdown` parser.
///
/// # Errors
///
/// A file that cannot be listed, read or decoded as UTF-8.
pub fn collect_pages(session: &WorkspaceSession) -> Result<Vec<SitePage>, ExportError> {
    let files = session
        .markdown_files()
        .map_err(|error| ExportError::io("listing the workspace", std::io::Error::other(error)))?;
    files
        .iter()
        .map(|file| {
            let absolute = session.absolute(file);
            let bytes = std::fs::read(&absolute).map_err(|error| {
                ExportError::io(format!("reading {}", absolute.display()), error)
            })?;
            SitePage::from_bytes(file.as_str(), &bytes)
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
    /// Decodes and parses the bytes of one Markdown file.
    ///
    /// # Errors
    ///
    /// Bytes that are not UTF-8.
    pub fn from_bytes(path: &str, bytes: &[u8]) -> Result<Self, ExportError> {
        let (source, _) = BufferMetadata::decode(bytes).map_err(|error| {
            ExportError::io(
                format!("decoding {path}"),
                std::io::Error::new(std::io::ErrorKind::InvalidData, error.to_string()),
            )
        })?;
        let tree = SyntaxTree::parse(&source, DialectFlags::pica());
        Ok(Self {
            path: path.to_owned(),
            source,
            tree,
        })
    }
}
