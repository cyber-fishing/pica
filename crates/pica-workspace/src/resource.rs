//! Content-based classification for files opened as workspace resources.
//!
//! Markdown and PDF keep their established fast paths in the shell. Every
//! other file is probed by content here: recognised media never enters a text
//! buffer, while an unrecognised file becomes editable source only after a
//! bounded read, full UTF-8 validation and the ordinary document parse.

use std::fmt;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::time::SystemTime;

use pica_media::{MediaKind, MediaProbe, probe_reader};

use crate::error::WorkspaceError;
use crate::media::MediaProbeError;
use crate::path::WorkspacePath;
use crate::session::{WorkspaceConfig, WorkspaceSession, shown};
use crate::staged_open::{LoadedDocument, StagedOpen};
use crate::{sandbox, tree};

/// The largest previously unopened text resource that classification reads.
/// Known Markdown documents retain their existing open path and budget.
pub const MAX_RESOURCE_TEXT_BYTES: u64 = 64 * 1024 * 1024;

/// Why an unrecognised file has no source representation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinaryReason {
    /// The complete file is not valid UTF-8.
    InvalidUtf8,
    /// NUL is a binary signal for the generic resource opener, even though it
    /// is valid Unicode and remains valid in explicitly opened documents.
    Nul,
    /// Reading the whole file would exceed the source-resource budget.
    TooLarge,
}

/// The route selected from a file's current bytes.
pub enum ResourceClass {
    /// A fully decoded and parsed source document, ready for the registry.
    Text(Box<LoadedDocument>),
    /// Recognised audio. Backend failure must not turn this into source.
    Audio(MediaProbe),
    /// Recognised video. Backend failure must not turn this into source.
    Video(MediaProbe),
    /// An image has no standalone renderer in this slice.
    Image(MediaProbe),
    /// No safe source or media representation exists.
    Binary(BinaryReason),
}

impl fmt::Debug for ResourceClass {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text(_) => formatter.write_str("Text(..)"),
            Self::Audio(probe) => formatter.debug_tuple("Audio").field(probe).finish(),
            Self::Video(probe) => formatter.debug_tuple("Video").field(probe).finish(),
            Self::Image(probe) => formatter.debug_tuple("Image").field(probe).finish(),
            Self::Binary(reason) => formatter.debug_tuple("Binary").field(reason).finish(),
        }
    }
}

/// The file version observed by classification. Same-length rewrites that also
/// preserve the modification time remain the documented freshness limitation.
#[derive(Clone, Debug)]
pub struct ResourceVersion {
    len: u64,
    modified: Option<SystemTime>,
}

impl ResourceVersion {
    fn of(len: u64, metadata: &std::fs::Metadata) -> Self {
        Self {
            len,
            modified: metadata.modified().ok(),
        }
    }

    fn matches(&self, metadata: &std::fs::Metadata) -> bool {
        metadata.is_file()
            && self.len == metadata.len()
            && self.modified == metadata.modified().ok()
    }
}

/// A sandboxed classification bound to one canonical file and version.
#[derive(Debug)]
pub struct ClassifiedResource {
    /// The workspace-relative path used by tabs and recent files.
    pub path: WorkspacePath,
    /// The canonical local source for a media backend.
    pub real: PathBuf,
    /// What the current bytes are.
    pub class: ResourceClass,
    version: ResourceVersion,
}

impl ClassifiedResource {
    /// Whether the file still has the version that was classified. Publication
    /// uses this as a final gate; text registration additionally verifies the
    /// loaded content through the ordinary document fingerprint.
    #[must_use]
    pub fn is_current(&self) -> bool {
        std::fs::metadata(&self.real).is_ok_and(|metadata| self.version.matches(&metadata))
    }
}

/// An owned classifier safe to move to a background executor.
#[derive(Clone, Debug)]
pub struct ResourceClassifier {
    root: PathBuf,
    config: WorkspaceConfig,
}

impl ResourceClassifier {
    /// A classifier for the canonical workspace `root`.
    #[must_use]
    pub fn new(root: PathBuf, config: WorkspaceConfig) -> Self {
        Self { root, config }
    }

    /// Revalidates the canonical sandbox, tree visibility and regular-file
    /// contract, then classifies the current bytes. Recognised media probing
    /// stays bounded; only an unrecognised file within the text budget is read
    /// in full, and that read is still capped with `take(limit + 1)`.
    ///
    /// # Errors
    ///
    /// Returns a path, visibility or I/O error. Unrecognised content is not an
    /// error: it becomes either `Text` or `Binary`.
    pub fn classify(&self, path: &WorkspacePath) -> Result<ClassifiedResource, MediaProbeError> {
        self.classify_with(path, false)
    }

    /// Classifies a resource explicitly opened in the desktop. Git ignores
    /// still apply to workspace discovery and the default classifier.
    ///
    /// # Errors
    ///
    /// Returns the same sandbox, file type and I/O errors as [`Self::classify`].
    pub fn classify_explicit(
        &self,
        path: &WorkspacePath,
    ) -> Result<ClassifiedResource, MediaProbeError> {
        self.classify_with(path, true)
    }

    fn classify_with(
        &self,
        path: &WorkspacePath,
        explicit: bool,
    ) -> Result<ClassifiedResource, MediaProbeError> {
        let real =
            sandbox::check_real(&self.root, path, &shown(path)).map_err(|error| match error {
                WorkspaceError::NotFound { .. } => MediaProbeError::Missing,
                _ => MediaProbeError::Unsafe,
            })?;
        let metadata = std::fs::metadata(&real).map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                MediaProbeError::Missing
            } else {
                MediaProbeError::Io(error.to_string())
            }
        })?;
        if !metadata.is_file() {
            return Err(MediaProbeError::NotAFile);
        }
        let admitted = if explicit {
            tree::is_explicit_open_target(&self.root, &self.config, path, &real)
        } else {
            tree::is_listed(&self.root, &self.config, path)
        };
        match admitted {
            Ok(true) => {}
            Ok(false) | Err(_) => return Err(MediaProbeError::Unsafe),
        }

        let mut file = File::open(&real).map_err(|error| MediaProbeError::Io(error.to_string()))?;
        // The path check above avoids opening ordinary special files. Validate
        // the handle too, and use its metadata for every size/version decision:
        // another process may have replaced the directory entry since then.
        let metadata = file
            .metadata()
            .map_err(|error| MediaProbeError::Io(error.to_string()))?;
        if !metadata.is_file() {
            return Err(MediaProbeError::NotAFile);
        }
        let probe =
            probe_reader(&mut file).map_err(|error| MediaProbeError::Io(error.to_string()))?;
        let version = ResourceVersion::of(metadata.len(), &metadata);
        if let Some(probe) = probe {
            let class = match probe.kind {
                MediaKind::Audio => ResourceClass::Audio(probe),
                MediaKind::Video => ResourceClass::Video(probe),
                MediaKind::Image => ResourceClass::Image(probe),
            };
            return Ok(ClassifiedResource {
                path: path.clone(),
                real,
                class,
                version,
            });
        }

        if metadata.len() > MAX_RESOURCE_TEXT_BYTES {
            return Ok(ClassifiedResource {
                path: path.clone(),
                real,
                class: ResourceClass::Binary(BinaryReason::TooLarge),
                version,
            });
        }
        file.seek(SeekFrom::Start(0))
            .map_err(|error| MediaProbeError::Io(error.to_string()))?;
        let mut bytes = Vec::with_capacity(metadata.len() as usize);
        file.take(MAX_RESOURCE_TEXT_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| MediaProbeError::Io(error.to_string()))?;
        if bytes.len() as u64 > MAX_RESOURCE_TEXT_BYTES {
            return Ok(ClassifiedResource {
                path: path.clone(),
                real,
                class: ResourceClass::Binary(BinaryReason::TooLarge),
                version,
            });
        }
        if bytes.contains(&0) {
            return Ok(ClassifiedResource {
                path: path.clone(),
                real,
                class: ResourceClass::Binary(BinaryReason::Nul),
                version,
            });
        }
        let staged = StagedOpen {
            path: path.clone(),
            canonical: real.clone(),
            dialect: self.config.dialect,
            len: metadata.len(),
        };
        let class = match staged.parse(&bytes, &metadata) {
            Ok(loaded) => ResourceClass::Text(Box::new(loaded)),
            Err(WorkspaceError::Decode { .. }) => ResourceClass::Binary(BinaryReason::InvalidUtf8),
            Err(error) => return Err(MediaProbeError::Io(error.to_string())),
        };
        Ok(ClassifiedResource {
            path: path.clone(),
            real,
            class,
            version,
        })
    }
}

impl WorkspaceSession {
    /// A [`ResourceClassifier`] for this workspace, movable to a background
    /// thread without borrowing the document registry.
    #[must_use]
    pub fn resource_classifier(&self) -> ResourceClassifier {
        ResourceClassifier::new(self.root().to_path_buf(), *self.config())
    }
}
