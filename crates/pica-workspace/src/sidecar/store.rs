//! Multi-device HLC-merged workspace sidecar store with strict single-file
//! isolation and canonical workspace path sandboxing.

use std::path::{Path, PathBuf};

use pica_markdown::{DialectFlags, SyntaxTree};

use crate::error::WorkspaceError;
use crate::sandbox;
use crate::sidecar::comments::{ResolvedCommentThread, document_comments_hash, relocate_selector};
use crate::sidecar::fingerprint::{DocumentFingerprints, compute_document_fingerprints_from_tree};
use crate::sidecar::hlc::{HlcClock, shard_file_name};
use crate::sidecar::presentation::{ResolvedDocumentPresentation, resolve_presentation};
use crate::sidecar::{SIDECAR_COMMENTS_DIR, SIDECAR_META_DIR, SidecarError, SidecarWorkspaceMode};

/// Complete fingerprint-guarded presentation and relocated comment view for one
/// document, resolved without mutating disk or `.md` bytes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ResolvedDocumentSidecar {
    /// Normalized workspace-relative document path.
    pub doc_rel_path: String,
    /// Current CST fingerprints of tables and foldable/wrappable blocks.
    pub fingerprints: DocumentFingerprints,
    /// Matched presentation overlays and any detected stale keys.
    pub presentation: ResolvedDocumentPresentation,
    /// Live comment threads paired with their relocated document anchors.
    pub comments: Vec<ResolvedCommentThread>,
}

/// Per-workspace sidecar storage engine managing:
/// - 64-shard `.pica-meta/<device-id>/<00..3f>.json` presentation metadata;
/// - Per-document `.pica-comments/<device-id>/<doc-hash>.json` comment threads.
///
/// Reads deterministically merge all `<device-id>` subdirectories using HLC LWW
/// and tombstone rules; writes touch only this store's own `<device-id>`
/// subdirectory via atomic temp-file + rename replacement.
#[derive(Clone, Debug)]
pub struct SidecarStore {
    pub(super) workspace_root: PathBuf,
    pub(super) device_id: String,
    pub(super) clock: HlcClock,
}

impl SidecarStore {
    /// Opens a sidecar store for folder workspace `workspace_root` using `device_id`.
    ///
    /// Lazily creates `.pica-meta/` and `.pica-comments/` only when data is
    /// actually written. Refuses regular file paths with
    /// [`SidecarError::SingleFileModeDisallowed`].
    ///
    /// # Errors
    ///
    /// Returns [`SidecarError::SingleFileModeDisallowed`] if `workspace_root`
    /// points to a file instead of a workspace directory,
    /// [`SidecarError::InvalidWorkspaceRoot`] if it cannot be resolved, or
    /// [`SidecarError::InvalidDeviceId`] for unsafe device identifiers.
    pub fn open(workspace_root: &Path, device_id: impl Into<String>) -> Result<Self, SidecarError> {
        let device_id = validate_device_id(device_id.into())?;
        let meta = std::fs::metadata(workspace_root).map_err(|source| {
            if source.kind() == std::io::ErrorKind::NotFound {
                SidecarError::InvalidWorkspaceRoot {
                    path: workspace_root.to_path_buf(),
                    reason: "workspace root does not exist",
                }
            } else {
                SidecarError::Io {
                    path: workspace_root.to_path_buf(),
                    source,
                }
            }
        })?;
        if meta.is_file() {
            return Err(SidecarError::SingleFileModeDisallowed);
        }
        if !meta.is_dir() {
            return Err(SidecarError::InvalidWorkspaceRoot {
                path: workspace_root.to_path_buf(),
                reason: "workspace root is not a directory",
            });
        }
        let canonical =
            std::fs::canonicalize(workspace_root).map_err(|source| SidecarError::Io {
                path: workspace_root.to_path_buf(),
                source,
            })?;
        let clock = HlcClock::new(device_id.clone());
        Ok(Self {
            workspace_root: canonical,
            device_id,
            clock,
        })
    }

    /// Opens a sidecar store while explicitly enforcing the session's workspace
    /// vs single-file mode.
    ///
    /// Always refuses [`SidecarWorkspaceMode::SingleFile`] (or `workspace_root == None`)
    /// with [`SidecarError::SingleFileModeDisallowed`] without touching disk.
    ///
    /// # Errors
    ///
    /// Returns [`SidecarError::SingleFileModeDisallowed`] in single-file mode,
    /// or the same errors as [`Self::open`].
    pub fn open_in_mode(
        workspace_root: Option<&Path>,
        device_id: impl Into<String>,
        mode: SidecarWorkspaceMode,
    ) -> Result<Self, SidecarError> {
        if mode == SidecarWorkspaceMode::SingleFile {
            return Err(SidecarError::SingleFileModeDisallowed);
        }
        let Some(root) = workspace_root else {
            return Err(SidecarError::SingleFileModeDisallowed);
        };
        Self::open(root, device_id)
    }

    /// Canonical absolute workspace root directory.
    #[must_use]
    pub fn workspace_root(&self) -> &Path {
        &self.workspace_root
    }

    /// Validated device identifier owning writes from this store instance.
    #[must_use]
    pub fn device_id(&self) -> &str {
        &self.device_id
    }

    /// Mutable access to the store's Hybrid Logical Clock.
    pub fn clock_mut(&mut self) -> &mut HlcClock {
        &mut self.clock
    }

    /// Root `.pica-meta` directory path inside the workspace.
    #[must_use]
    pub fn meta_dir(&self) -> PathBuf {
        self.workspace_root.join(SIDECAR_META_DIR)
    }

    /// Root `.pica-comments` directory path inside the workspace.
    #[must_use]
    pub fn comments_dir(&self) -> PathBuf {
        self.workspace_root.join(SIDECAR_COMMENTS_DIR)
    }

    /// Returns this device's `.pica-meta/<device-id>/<00..3f>.json` path for `doc_rel_path`.
    ///
    /// # Errors
    ///
    /// Returns [`SidecarError::PathOutsideWorkspace`] or [`SidecarError::InvalidDocumentPath`]
    /// if `doc_rel_path` escapes the workspace or targets an internal directory.
    pub fn meta_shard_path(&self, doc_rel_path: &str) -> Result<PathBuf, SidecarError> {
        let norm = self.normalize_doc_path(doc_rel_path)?;
        Ok(self
            .meta_dir()
            .join(&self.device_id)
            .join(shard_file_name(&norm)))
    }

    /// Returns this device's `.pica-comments/<device-id>/<doc-hash>.json` path for `doc_rel_path`.
    ///
    /// # Errors
    ///
    /// Returns [`SidecarError::PathOutsideWorkspace`] or [`SidecarError::InvalidDocumentPath`]
    /// if `doc_rel_path` escapes the workspace or targets an internal directory.
    pub fn comments_file_path(&self, doc_rel_path: &str) -> Result<PathBuf, SidecarError> {
        let norm = self.normalize_doc_path(doc_rel_path)?;
        Ok(self
            .comments_dir()
            .join(&self.device_id)
            .join(format!("{}.json", document_comments_hash(&norm))))
    }

    /// Computes CST fingerprints for `doc_text`, resolves fingerprint-guarded
    /// presentation overlays, and relocates all live comment threads.
    ///
    /// Never modifies `.md` bytes or writes to disk.
    ///
    /// # Errors
    ///
    /// Returns path validation, I/O, or JSON parse errors.
    pub fn resolve_document_sidecar(
        &self,
        doc_rel_path: &str,
        doc_text: &str,
    ) -> Result<ResolvedDocumentSidecar, SidecarError> {
        let tree = SyntaxTree::parse(doc_text, DialectFlags::pica());
        self.resolve_document_sidecar_with_tree(doc_rel_path, doc_text, &tree)
    }

    /// Like [`Self::resolve_document_sidecar`], reusing an already-parsed
    /// [`SyntaxTree`].
    ///
    /// # Errors
    ///
    /// Returns path validation, I/O, or JSON parse errors.
    pub fn resolve_document_sidecar_with_tree(
        &self,
        doc_rel_path: &str,
        doc_text: &str,
        tree: &SyntaxTree,
    ) -> Result<ResolvedDocumentSidecar, SidecarError> {
        let norm = self.normalize_doc_path(doc_rel_path)?;
        let fingerprints = compute_document_fingerprints_from_tree(tree, doc_text);
        let presentation_record = self.get_document_presentation(&norm)?;
        let presentation = resolve_presentation(&presentation_record, &fingerprints);
        let comments = self
            .list_comments(&norm)?
            .into_iter()
            .map(|thread| {
                let anchor = relocate_selector(doc_text, &thread.selector);
                ResolvedCommentThread { thread, anchor }
            })
            .collect();

        Ok(ResolvedDocumentSidecar {
            doc_rel_path: norm,
            fingerprints,
            presentation,
            comments,
        })
    }

    pub(super) fn normalize_doc_path(&self, doc_rel_path: &str) -> Result<String, SidecarError> {
        let resolved =
            sandbox::resolve(&self.workspace_root, doc_rel_path).map_err(|err| match err {
                WorkspaceError::OutsideWorkspace { path } => {
                    SidecarError::PathOutsideWorkspace { path }
                }
                WorkspaceError::InvalidPath { path, reason } => SidecarError::InvalidDocumentPath {
                    path: path.display().to_string(),
                    reason,
                },
                other => SidecarError::Workspace(other),
            })?;
        if resolved.components().any(|part| {
            part.eq_ignore_ascii_case(".git")
                || part.eq_ignore_ascii_case(SIDECAR_META_DIR)
                || part.eq_ignore_ascii_case(SIDECAR_COMMENTS_DIR)
                || part.eq_ignore_ascii_case(crate::WORKSPACE_CACHE_DIR)
        }) {
            return Err(SidecarError::InvalidDocumentPath {
                path: resolved.as_str().to_owned(),
                reason: "document path cannot reside inside internal metadata directories",
            });
        }
        Ok(resolved.as_str().to_owned())
    }

    pub(super) fn list_device_dirs(&self, base_dir: &Path) -> Result<Vec<PathBuf>, SidecarError> {
        match std::fs::symlink_metadata(base_dir) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    return Err(SidecarError::PathOutsideWorkspace {
                        path: base_dir.to_path_buf(),
                    });
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(source) => {
                return Err(SidecarError::Io {
                    path: base_dir.to_path_buf(),
                    source,
                });
            }
        }
        let mut dirs = Vec::new();
        let rd = std::fs::read_dir(base_dir).map_err(|source| SidecarError::Io {
            path: base_dir.to_path_buf(),
            source,
        })?;
        for entry in rd.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() || !ft.is_dir() {
                continue;
            }
            let path = entry.path();
            if let Ok(canon) = std::fs::canonicalize(&path)
                && canon.starts_with(&self.workspace_root)
            {
                dirs.push(path);
            }
        }
        dirs.sort();
        Ok(dirs)
    }

    pub(super) fn read_json_if_exists<T: serde::de::DeserializeOwned>(
        &self,
        path: &Path,
    ) -> Result<Option<T>, SidecarError> {
        match std::fs::symlink_metadata(path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(SidecarError::PathOutsideWorkspace {
                        path: path.to_path_buf(),
                    });
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(source) => {
                return Err(SidecarError::Io {
                    path: path.to_path_buf(),
                    source,
                });
            }
        }
        let canon = std::fs::canonicalize(path).map_err(|source| SidecarError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        if !canon.starts_with(&self.workspace_root) {
            return Err(SidecarError::PathOutsideWorkspace {
                path: path.to_path_buf(),
            });
        }
        let bytes = std::fs::read(&canon).map_err(|source| SidecarError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        let parsed = serde_json::from_slice(&bytes).map_err(|err| SidecarError::InvalidData {
            path: path.to_path_buf(),
            reason: err.to_string(),
        })?;
        Ok(Some(parsed))
    }
}

fn validate_device_id(device_id: String) -> Result<String, SidecarError> {
    let valid = !device_id.is_empty()
        && device_id.len() <= 64
        && device_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if valid {
        Ok(device_id)
    } else {
        Err(SidecarError::InvalidDeviceId { device_id })
    }
}
