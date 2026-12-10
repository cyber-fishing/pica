//! Sandboxed probing of workspace media files (ADR 0004). The content sniffing
//! itself lives in `pica-media`, so export can use it without this crate.

use std::collections::HashMap;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::UNIX_EPOCH;

use pica_media::{MediaKind, MediaProbe, is_raster_extension, probe_reader};

use crate::error::WorkspaceError;
use crate::path::WorkspacePath;
use crate::session::{EntryKind, TreeEntry, WorkspaceConfig, WorkspaceSession, shown};
use crate::{sandbox, tree};

/// What identifies one version of a file: path, length and modification time.
type Version = (PathBuf, u64, u128);

/// Probe results by file version, shared by every analysis so an unchanged
/// embed is not re-read (up to 64 KiB plus a `moov`) on every revision of its
/// document. A rewrite that keeps both the length and the mtime is the
/// documented freshness limit, as for the image store.
static PROBES: Mutex<Option<HashMap<Version, Option<MediaProbe>>>> = Mutex::new(None);
/// Entries kept before the cache is cleared.
const MAX_CACHED_PROBES: usize = 1024;

fn cached_probe(version: &Version) -> Option<Option<MediaProbe>> {
    let guard = PROBES.lock().unwrap_or_else(PoisonError::into_inner);
    guard.as_ref()?.get(version).cloned()
}

fn remember_probe(version: Version, probe: Option<MediaProbe>) {
    let mut guard = PROBES.lock().unwrap_or_else(PoisonError::into_inner);
    let map = guard.get_or_insert_with(HashMap::new);
    if map.len() >= MAX_CACHED_PROBES {
        map.clear();
    }
    map.insert(version, probe);
}

/// Why a path could not be probed as media.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum MediaProbeError {
    /// Nothing exists at the path.
    #[error("file does not exist")]
    Missing,
    /// The path leaves the workspace, is hidden or ignored, or is a link that
    /// escapes.
    #[error("file is outside the workspace or not listed")]
    Unsafe,
    /// The path is not a regular file.
    #[error("not a regular file")]
    NotAFile,
    /// The file could not be read.
    #[error("cannot read file: {0}")]
    Io(String),
    /// The content is not a recognised image, audio or video container.
    #[error("content is not a recognised image, audio or video")]
    Unrecognised,
}

/// A sandboxed, probed media file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedMedia {
    /// The canonical file the bytes live in; valid until the file changes.
    pub real: PathBuf,
    /// What the content is.
    pub probe: MediaProbe,
}

/// An owned prober that is safe to move to a background executor: it holds
/// only the canonical root and the file-tree rules.
#[derive(Clone, Debug)]
pub struct MediaProber {
    root: PathBuf,
    config: WorkspaceConfig,
}

impl MediaProber {
    /// A prober for the workspace rooted at the canonical `root`.
    #[must_use]
    pub fn new(root: PathBuf, config: WorkspaceConfig) -> Self {
        Self { root, config }
    }

    /// [`MediaProber::probe`] for an absolute path (or a workspace-relative
    /// one) as the editor resolves it lexically from a Markdown destination.
    /// The path is sandbox-resolved again here, so a lexical result is never
    /// trusted.
    ///
    /// # Errors
    ///
    /// See [`MediaProbeError`].
    pub fn probe_path(&self, path: &std::path::Path) -> Result<ResolvedMedia, MediaProbeError> {
        let input = path.to_str().ok_or(MediaProbeError::Unsafe)?;
        let path = sandbox::resolve(&self.root, input).map_err(|error| match error {
            WorkspaceError::NotFound { .. } => MediaProbeError::Missing,
            _ => MediaProbeError::Unsafe,
        })?;
        self.probe(&path)
    }

    /// Re-validates `path` against the file system now (canonical sandbox and
    /// `is_listed`) and probes its content. Never writes, never follows a
    /// link out of the workspace, reads at most a bounded prefix.
    ///
    /// # Errors
    ///
    /// See [`MediaProbeError`].
    pub fn probe(&self, path: &WorkspacePath) -> Result<ResolvedMedia, MediaProbeError> {
        let real =
            sandbox::check_real(&self.root, path, &shown(path)).map_err(|error| match error {
                WorkspaceError::NotFound { .. } => MediaProbeError::Missing,
                _ => MediaProbeError::Unsafe,
            })?;
        let version = match std::fs::metadata(&real) {
            Ok(metadata) if metadata.is_file() => {
                let modified = metadata
                    .modified()
                    .ok()
                    .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |elapsed| elapsed.as_nanos());
                (real.clone(), metadata.len(), modified)
            }
            Ok(_) => return Err(MediaProbeError::NotAFile),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(MediaProbeError::Missing);
            }
            Err(error) => return Err(MediaProbeError::Io(error.to_string())),
        };
        if !crate::is_managed_media_path(path) {
            match tree::is_listed(&self.root, &self.config, path) {
                Ok(true) => {}
                Ok(false) | Err(_) => return Err(MediaProbeError::Unsafe),
            }
        }
        let probe = match cached_probe(&version) {
            Some(probe) => probe,
            None => {
                let mut file =
                    File::open(&real).map_err(|error| MediaProbeError::Io(error.to_string()))?;
                let probe = probe_reader(&mut file)
                    .map_err(|error| MediaProbeError::Io(error.to_string()))?;
                remember_probe(version, probe.clone());
                probe
            }
        }
        .ok_or(MediaProbeError::Unrecognised)?;
        Ok(ResolvedMedia { real, probe })
    }
    /// Finds the closest listed raster images in the same directory, in the
    /// Files tree's order. Only the file signatures are read.
    #[must_use]
    pub fn adjacent_images(&self, path: &WorkspacePath) -> [Option<WorkspacePath>; 2] {
        let parent = path.parent();
        let directory = match &parent {
            Some(parent) => match sandbox::check_real(&self.root, parent, &shown(parent)) {
                Ok(real) => real,
                Err(_) => return [None, None],
            },
            None => self.root.clone(),
        };
        let entries = tree::list_dir(&self.root, &self.config, parent.as_ref(), &directory, false)
            .unwrap_or_default();
        let Some(index) = entries.iter().position(|entry| &entry.path == path) else {
            return [None, None];
        };
        let image_path = |entry: &TreeEntry| {
            let extension = Path::new(&entry.name).extension()?.to_str()?;
            (entry.kind == EntryKind::Other
                && is_raster_extension(extension)
                && self
                    .probe(&entry.path)
                    .is_ok_and(|media| media.probe.kind == MediaKind::Image))
            .then(|| entry.path.clone())
        };
        [
            entries[..index].iter().rev().find_map(image_path),
            entries[index + 1..].iter().find_map(image_path),
        ]
    }
}

impl WorkspaceSession {
    /// A [`MediaProber`] for this workspace, movable to a background thread.
    #[must_use]
    pub fn media_prober(&self) -> MediaProber {
        MediaProber::new(self.root().to_path_buf(), *self.config())
    }
}
