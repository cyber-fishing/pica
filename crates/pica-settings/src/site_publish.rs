//! Last completed Git publication, scoped to the current workspace.

use std::io::Read as _;
use std::path::Path;

use serde::{Deserialize, Serialize};

const FILE: &str = ".pica-publish.toml";
const LIMIT: u64 = 16 * 1024;

/// The destination and appearance of the last successful publication.
/// Credentials and permission to replace history are never part of this record.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct SitePublishRecord {
    /// Validated Git remote address.
    pub remote: String,
    /// Remote branch.
    pub branch: String,
    /// Optional folder within the remote branch.
    pub folder: Option<String>,
    /// Public HTTP(S) base URL.
    pub url: Option<String>,
    /// Site title.
    pub title: String,
    /// Whether the dark export theme was used.
    pub dark: bool,
    /// Whether the export refused broken links.
    pub strict: bool,
    /// Time of the successful push in Unix seconds.
    pub published_at: u64,
}

impl SitePublishRecord {
    /// Reads the record from an existing workspace. Missing or invalid records
    /// have no effect on the default settings.
    #[must_use]
    pub fn load(root: &Path) -> Option<Self> {
        let path = root.join(FILE);
        let metadata = std::fs::symlink_metadata(&path).ok()?;
        if !metadata.is_file() || metadata.len() > LIMIT {
            return None;
        }
        let mut text = String::new();
        std::fs::File::open(path)
            .ok()?
            .take(LIMIT + 1)
            .read_to_string(&mut text)
            .ok()?;
        (text.len() as u64 <= LIMIT)
            .then(|| toml::from_str(&text).ok())
            .flatten()
    }

    /// Atomically saves a record after the publisher has validated the remote
    /// and reported success.
    ///
    /// # Errors
    /// Returns an error for I/O errors or if the record exceeds its size limit.
    pub fn save(&self, root: &Path) -> Result<(), crate::SettingsError> {
        let path = root.join(FILE);
        let text = toml::to_string(self)?;
        if text.len() as u64 > LIMIT {
            return Err(crate::SettingsError::Io {
                action: "save oversized publish record in",
                path,
                source: std::io::ErrorKind::InvalidData.into(),
            });
        }
        crate::store::write_atomic(&path, text.as_bytes())
    }

    /// Removes this workspace's publication record, if any.
    ///
    /// # Errors
    /// Returns file I/O failures other than an already absent record.
    pub fn clear(root: &Path) -> std::io::Result<()> {
        match std::fs::remove_file(root.join(FILE)) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }
}
