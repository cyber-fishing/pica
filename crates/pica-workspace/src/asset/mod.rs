//! Content-addressed, bounded media imports (images, audio, video) for
//! clipboard, drag-and-drop and file-picker entry points. The store owns only
//! filesystem configuration, so it can be moved to a background executor
//! without moving the document registry.
//!
//! Images are decoded in memory to validate them; audio and video are
//! streamed (hash, copy and verification in fixed-size chunks), so a
//! multi-gigabyte file never sits in memory. Every kind is stored as
//! `pica-<hash>.<ext>` in the asset directory, written atomically.

pub(crate) mod collect;
mod kind;
mod references;
mod stream;
#[cfg(test)]
mod tests;
mod vault;

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use pica_media::{RasterDecodeError, copy_hashed, decode_raster, mark_process_start, probe_reader};

pub use self::collect::{
    CollectDisposition, CollectProgress, MediaCollectPlan, MediaCollectReport, RewrittenOpenNote,
    ScatteredMediaItem, collect_scattered_media, collect_scattered_media_with_progress,
    finalize_collected_originals_with_protected, plan_media_collection,
};
pub use self::kind::{
    AssetKind, MAX_AUDIO_BYTES, MAX_FILE_BYTES, MAX_IMAGE_BYTES, MAX_VIDEO_BYTES,
    is_importable_media_path,
};
pub(crate) use self::kind::{sanitize_generic_extension, stored_extension};
pub use self::vault::{
    AssetImportMeta, AssetLedger, AssetOrigin, AssetProvenance, DEFAULT_AUTO_GC_GRACE_SECS,
    MEDIA_LEDGER_FILE, MediaGcReport, MediaVaultReport, VaultAssetStatus, VaultKindStats,
    gc_media_vault, media_gc_due, scan_media_vault,
};
pub(crate) use self::vault::{ledger_lock, now_unix_secs};
use crate::error::WorkspaceError;
use crate::path::WorkspacePath;
use crate::session::{WorkspaceConfig, WorkspaceSession, shown};
use crate::uri::encode_markdown_path;
use crate::visibility::Visibility;
use crate::{atomic, sandbox, tree};
pub use pica_media::MAX_RASTER_DIMENSION as MAX_ASSET_DIMENSION;

/// A successfully imported asset and the document-relative reference to it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredAsset {
    /// Workspace-relative path of the resource.
    pub path: WorkspacePath,
    /// Percent-encoded destination relative to the source document.
    pub destination: String,
    /// Complete Markdown embed ready for one paste transaction: `![](…)` for
    /// images, `![name](…)` for audio and video.
    pub markdown: String,
    /// What the content is.
    pub kind: AssetKind,
    /// Decoded pixel size; only images are decoded.
    pub dimensions: Option<(u32, u32)>,
    /// Size of the stored file in bytes.
    pub bytes: u64,
    /// Whether identical content already existed and no write was needed.
    pub reused: bool,
}

/// Why an asset could not be imported.
#[derive(Debug, thiserror::Error)]
pub enum AssetError {
    /// The configured resource directory is not a safe relative path.
    #[error("invalid asset directory: {0}")]
    InvalidDirectory(&'static str),
    /// The file exceeds the byte budget of its kind.
    #[error("{kind:?} exceeds the {limit}-byte import limit")]
    TooLarge {
        /// What the content is.
        kind: AssetKind,
        /// The budget that was exceeded.
        limit: u64,
    },
    /// The bytes are not a supported image, audio or video container.
    #[error("unsupported image, audio or video file; images must be PNG, JPEG, GIF, WebP or BMP")]
    UnsupportedFormat,
    /// The image failed bounded decoding.
    #[error("cannot decode image: {0}")]
    Decode(String),
    /// A zero-sized image cannot be displayed.
    #[error("image has zero width or height")]
    Empty,
    /// The resource directory is excluded by the active file-tree rules.
    #[error("asset directory is hidden or ignored by the file tree: {0}")]
    Ignored(WorkspacePath),
    /// The short content hash named an existing file with different bytes.
    #[error("asset content hash collision at {0}")]
    Collision(WorkspacePath),
    /// The source file changed while it was being copied.
    #[error("the source file changed while it was being imported")]
    SourceChanged,
    /// The import was cancelled; nothing was stored.
    #[error("import cancelled")]
    Cancelled,
    /// Sandbox or atomic-I/O failure.
    #[error(transparent)]
    Workspace(#[from] WorkspaceError),
}

/// Cancellation and progress for one import, both optional.
#[derive(Clone, Copy, Default)]
pub struct ImportHooks<'a> {
    /// Checked between chunks; once set, the import stops and cleans up.
    pub cancel: Option<&'a AtomicBool>,
    /// Called with `(bytes copied, bytes expected)` after each chunk.
    pub progress: Option<&'a (dyn Fn(u64, u64) + Sync)>,
}

impl ImportHooks<'_> {
    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancel.is_some_and(|flag| flag.load(Ordering::Relaxed))
    }

    pub(crate) fn check(&self) -> Result<(), AssetError> {
        if self.cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            return Err(AssetError::Cancelled);
        }
        Ok(())
    }

    pub(crate) fn report(&self, done: u64, total: u64) {
        if let Some(progress) = self.progress {
            progress(done, total);
        }
    }
}

/// An owned workspace asset importer safe to use on a background thread.
#[derive(Clone, Debug)]
pub struct AssetStore {
    root: PathBuf,
    directory: WorkspacePath,
    config: WorkspaceConfig,
}

impl AssetStore {
    /// Creates a store under `root` using the default file-tree rules.
    ///
    /// # Errors
    ///
    /// Returns an error when the root cannot be canonicalized, the directory is
    /// not a safe workspace-relative path, or that directory is not listable.
    pub fn new(root: &Path, directory: &str) -> Result<Self, AssetError> {
        let root =
            std::fs::canonicalize(root).map_err(|error| WorkspaceError::from_io(root, error))?;
        Self::with_config(root, directory, WorkspaceConfig::default())
    }

    pub(crate) fn from_session(
        session: &WorkspaceSession,
        directory: &str,
    ) -> Result<Self, AssetError> {
        Self::with_config(session.root.clone(), directory, *session.config())
    }

    fn with_config(
        root: PathBuf,
        directory: &str,
        config: WorkspaceConfig,
    ) -> Result<Self, AssetError> {
        validate_directory(directory)?;
        mark_process_start();
        let directory = sandbox::resolve(&root, directory)?;
        if !crate::is_managed_media_path(&directory) {
            let absolute = directory
                .components()
                .fold(root.clone(), |path, part| path.join(part));
            if !Visibility::new(&root, &config).admits_chain(&absolute)
                || !tree::is_listed(&root, &config, &directory)?
            {
                return Err(AssetError::Ignored(directory));
            }
        }
        Ok(Self {
            root,
            directory,
            config,
        })
    }

    /// Whether this store writes into Pica's hidden categorized media vault (`.pica-assets`).
    #[must_use]
    pub fn is_managed_vault(&self) -> bool {
        crate::is_managed_media_path(&self.directory)
    }

    /// Validates and atomically imports encoded image bytes. Identical bytes
    /// produce the same content-addressed path and are written only once.
    ///
    /// # Errors
    ///
    /// Returns [`AssetError`] for an invalid or excessive image, an ignored or
    /// escaping destination, a hash collision, or an atomic-write failure.
    pub fn import_bytes(
        &self,
        document: &WorkspacePath,
        bytes: &[u8],
    ) -> Result<StoredAsset, AssetError> {
        self.import_bytes_with_meta(
            document,
            bytes,
            &AssetImportMeta {
                origin: AssetOrigin::Clipboard,
                original_name: None,
            },
        )
    }

    /// Like [`Self::import_bytes`], attaching explicit provenance metadata recorded in
    /// the vault ledger (`.pica-assets/ledger.json`).
    ///
    /// # Errors
    ///
    /// As [`Self::import_bytes`].
    pub fn import_bytes_with_meta(
        &self,
        document: &WorkspacePath,
        bytes: &[u8],
        meta: &AssetImportMeta,
    ) -> Result<StoredAsset, AssetError> {
        let digest = copy_hashed(
            &mut &bytes[..],
            &mut std::io::sink(),
            AssetKind::Image.max_bytes(),
            &|| false,
            &mut |_| {},
        )
        .map_err(|_| too_large(AssetKind::Image))?
        .digest;
        self.store_image(document, bytes, &digest, meta)
    }

    /// Validates `bytes` (whose SHA-256 is `digest`) and stores them.
    fn store_image(
        &self,
        document: &WorkspacePath,
        bytes: &[u8],
        digest: &str,
        meta: &AssetImportMeta,
    ) -> Result<StoredAsset, AssetError> {
        let (extension, width, height) = validate_image(bytes)?;
        let (path, real) = self.destination(AssetKind::Image, digest, extension)?;
        let reused = match std::fs::metadata(&real) {
            Ok(metadata) => {
                if !metadata.is_file() {
                    return Err(WorkspaceError::NotAFile { path: shown(&path) }.into());
                }
                if metadata.len() != bytes.len() as u64 {
                    return Err(AssetError::Collision(path));
                }
                let file = File::open(&real)
                    .map_err(|error| WorkspaceError::from_io(shown(&path), error))?;
                let mut existing = Vec::with_capacity(bytes.len());
                file.take(bytes.len() as u64 + 1)
                    .read_to_end(&mut existing)
                    .map_err(|error| WorkspaceError::from_io(shown(&path), error))?;
                if existing != bytes {
                    return Err(AssetError::Collision(path));
                }
                true
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let real = self.prepare_parent(&path)?;
                atomic::write_atomic(&real, bytes)?;
                false
            }
            Err(error) => return Err(WorkspaceError::from_io(shown(&path), error).into()),
        };
        self.record_provenance_if_managed(
            digest,
            &path,
            AssetKind::Image,
            bytes.len() as u64,
            Some((width, height)),
            document,
            meta,
        );
        let (destination, markdown) = self.reference(document, &path, "");
        Ok(StoredAsset {
            path,
            destination,
            markdown,
            kind: AssetKind::Image,
            dimensions: Some((width, height)),
            bytes: bytes.len() as u64,
            reused,
        })
    }

    /// Imports a user-selected file of any supported kind, without progress or
    /// cancellation. See [`Self::import_file_with`].
    ///
    /// # Errors
    ///
    /// As [`Self::import_file_with`].
    pub fn import_file(
        &self,
        document: &WorkspacePath,
        source: &Path,
    ) -> Result<StoredAsset, AssetError> {
        self.import_file_with(document, source, ImportHooks::default())
    }

    /// Imports a user-selected file: its content is probed (never its
    /// extension), checked against the budget of its kind, then stored. Images
    /// are decoded to validate them; audio and video are streamed. The source
    /// may be outside the workspace; only the destination is sandboxed. A
    /// failed or cancelled import leaves no stored file behind.
    ///
    /// # Errors
    ///
    /// Returns the source I/O error, [`AssetError::Cancelled`], or the
    /// validation and storage errors of the kind.
    pub fn import_file_with(
        &self,
        document: &WorkspacePath,
        source: &Path,
        hooks: ImportHooks<'_>,
    ) -> Result<StoredAsset, AssetError> {
        let original_name = source
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_owned);
        self.import_file_with_meta(
            document,
            source,
            hooks,
            &AssetImportMeta {
                origin: AssetOrigin::FilePicker,
                original_name,
            },
        )
    }

    /// Like [`Self::import_file_with`], attaching explicit provenance metadata recorded in
    /// the vault ledger (`.pica-assets/ledger.json`).
    ///
    /// # Errors
    ///
    /// As [`Self::import_file_with`].
    pub fn import_file_with_meta(
        &self,
        document: &WorkspacePath,
        source: &Path,
        hooks: ImportHooks<'_>,
        meta: &AssetImportMeta,
    ) -> Result<StoredAsset, AssetError> {
        hooks.check()?;
        let mut file =
            File::open(source).map_err(|error| WorkspaceError::from_io(source, error))?;
        let metadata = file
            .metadata()
            .map_err(|error| WorkspaceError::from_io(source, error))?;
        if !metadata.is_file() {
            return Err(WorkspaceError::NotAFile {
                path: source.to_path_buf(),
            }
            .into());
        }
        let probe = probe_reader(&mut file)
            .map_err(|error| WorkspaceError::from_io(source, error))?
            .ok_or(AssetError::UnsupportedFormat)?;
        let kind = AssetKind::from(probe.kind);
        if metadata.len() > kind.max_bytes() {
            return Err(too_large(kind));
        }
        file.seek(SeekFrom::Start(0))
            .map_err(|error| WorkspaceError::from_io(source, error))?;
        if kind == AssetKind::Image {
            let mut bytes = Vec::with_capacity(usize::try_from(metadata.len()).unwrap_or(0));
            let copied = copy_hashed(
                &mut file,
                &mut bytes,
                kind.max_bytes(),
                &|| hooks.is_cancelled(),
                &mut |done| hooks.report(done, metadata.len()),
            )
            .map_err(|error| stream::asset_error(error, kind, source, &self.directory))?;
            return self.store_image(document, &bytes, &copied.digest, meta);
        }
        self.import_stream(document, source, file, &probe, metadata.len(), hooks, meta)
    }

    /// Imports either a supported media asset (image/SVG/audio/video) or a
    /// generic local file attachment (such as PDF, archive, or dataset) into
    /// `.pica-assets/{images,audio,video,files}/` with SHA-256 deduplication
    /// and provenance recording.
    ///
    /// # Errors
    ///
    /// Returns [`AssetError`] if the file cannot be read, exceeds its byte
    /// budget, fails media validation, collides on hash, or cannot be stored.
    pub fn import_attachment_with_meta(
        &self,
        document: &WorkspacePath,
        source: &Path,
        hooks: ImportHooks<'_>,
        meta: &AssetImportMeta,
    ) -> Result<StoredAsset, AssetError> {
        hooks.check()?;
        let mut file =
            File::open(source).map_err(|error| WorkspaceError::from_io(source, error))?;
        let metadata = file
            .metadata()
            .map_err(|error| WorkspaceError::from_io(source, error))?;
        if !metadata.is_file() {
            return Err(WorkspaceError::NotAFile {
                path: source.to_path_buf(),
            }
            .into());
        }
        let probe =
            probe_reader(&mut file).map_err(|error| WorkspaceError::from_io(source, error))?;
        file.seek(SeekFrom::Start(0))
            .map_err(|error| WorkspaceError::from_io(source, error))?;
        if let Some(probe) = probe {
            let kind = AssetKind::from(probe.kind);
            if metadata.len() > kind.max_bytes() {
                return Err(too_large(kind));
            }
            if probe.container == pica_media::Container::Svg {
                return self.import_unprobed_stream(
                    document,
                    source,
                    file,
                    AssetKind::Image,
                    "svg",
                    metadata.len(),
                    hooks,
                    meta,
                    true,
                );
            }
            if kind == AssetKind::Image {
                let mut bytes = Vec::with_capacity(usize::try_from(metadata.len()).unwrap_or(0));
                let copied = copy_hashed(
                    &mut file,
                    &mut bytes,
                    kind.max_bytes(),
                    &|| hooks.is_cancelled(),
                    &mut |done| hooks.report(done, metadata.len()),
                )
                .map_err(|error| stream::asset_error(error, kind, source, &self.directory))?;
                return self.store_image(document, &bytes, &copied.digest, meta);
            }
            return self.import_stream(document, source, file, &probe, metadata.len(), hooks, meta);
        }
        if metadata.len() > AssetKind::File.max_bytes() {
            return Err(too_large(AssetKind::File));
        }
        let extension = sanitize_generic_extension(source);
        self.import_unprobed_stream(
            document,
            source,
            file,
            AssetKind::File,
            &extension,
            metadata.len(),
            hooks,
            meta,
            false,
        )
    }

    /// The workspace path and real location of `pica-<digest>.<extension>`,
    /// categorized into `images/` / `audio/` / `video/` inside `.pica-assets`
    /// and checked against the workspace sandbox.
    pub(super) fn destination(
        &self,
        kind: AssetKind,
        digest: &str,
        extension: &str,
    ) -> Result<(WorkspacePath, PathBuf), AssetError> {
        let base_dir = if self.is_managed_vault() {
            self.directory.join(kind.vault_subdir())
        } else {
            self.directory.clone()
        };
        let filename = if extension.is_empty() {
            format!("pica-{}", &digest[..32])
        } else {
            format!("pica-{}.{extension}", &digest[..32])
        };
        let path = base_dir.join(&filename);
        if !self.is_managed_vault() && !tree::is_listed(&self.root, &self.config, &path)? {
            return Err(AssetError::Ignored(path));
        }
        let real = sandbox::check_real(&self.root, &path, &shown(&path))?;
        Ok((path, real))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn record_provenance_if_managed(
        &self,
        digest: &str,
        path: &WorkspacePath,
        kind: AssetKind,
        bytes: u64,
        dimensions: Option<(u32, u32)>,
        document: &WorkspacePath,
        meta: &AssetImportMeta,
    ) {
        if !self.is_managed_vault() {
            return;
        }
        let Ok(vault_abs) =
            sandbox::check_real(&self.root, &self.directory, &shown(&self.directory))
        else {
            return;
        };
        vault::record_provenance(
            &vault_abs,
            AssetProvenance {
                asset_id: format!("sha256:{digest}"),
                relative_path: path.as_str().to_owned(),
                kind,
                bytes,
                dimensions,
                imported_at_secs: vault::now_unix_secs(),
                origin: meta.origin,
                original_name: meta.original_name.clone(),
                first_inserted_in: Some(document.as_str().to_owned()),
                public_urls: BTreeMap::new(),
            },
        );
    }

    /// Creates the missing parents of `path` and revalidates it immediately
    /// before the write, like the workspace's other file APIs.
    fn prepare_parent(&self, path: &WorkspacePath) -> Result<PathBuf, AssetError> {
        let real = sandbox::check_real(&self.root, path, &shown(path))?;
        if let Some(parent) = real.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| WorkspaceError::from_io(shown(path), error))?;
        }
        Ok(sandbox::check_real(&self.root, path, &shown(path))?)
    }

    /// Creates the asset directory if missing and returns its real location,
    /// revalidated against the sandbox.
    fn prepare_directory(&self) -> Result<PathBuf, AssetError> {
        let real = sandbox::check_real(&self.root, &self.directory, &shown(&self.directory))?;
        std::fs::create_dir_all(&real)
            .map_err(|error| WorkspaceError::from_io(shown(&self.directory), error))?;
        Ok(sandbox::check_real(
            &self.root,
            &self.directory,
            &shown(&self.directory),
        )?)
    }

    /// The destination relative to `document` and the Markdown embed or link of
    /// `path` with `label` as its text.
    fn reference(
        &self,
        document: &WorkspacePath,
        path: &WorkspacePath,
        label: &str,
    ) -> (String, String) {
        self.reference_with_embed(document, path, label, true)
    }

    pub(super) fn reference_with_embed(
        &self,
        document: &WorkspacePath,
        path: &WorkspacePath,
        label: &str,
        is_embed: bool,
    ) -> (String, String) {
        let relative = document.relative_path_to(Some(path));
        let destination = encode_markdown_path(&relative);
        let prefix = if is_embed { "!" } else { "" };
        let markdown = format!("{prefix}[{}]({destination})", escape_label(label));
        (destination, markdown)
    }
}

impl WorkspaceSession {
    /// Creates an owned importer that retains this workspace's current file-tree
    /// rules but no references to its documents, suitable for asynchronous I/O.
    ///
    /// # Errors
    ///
    /// Returns [`AssetError`] when the configured resource directory is unsafe,
    /// hidden, ignored, or cannot be resolved inside the workspace.
    pub fn asset_store(&self, directory: &str) -> Result<AssetStore, AssetError> {
        AssetStore::from_session(self, directory)
    }
}

fn too_large(kind: AssetKind) -> AssetError {
    AssetError::TooLarge {
        kind,
        limit: kind.max_bytes(),
    }
}

fn validate_image(bytes: &[u8]) -> Result<(&'static str, u32, u32), AssetError> {
    let image = decode_raster(bytes).map_err(|error| match error {
        RasterDecodeError::Read(_) | RasterDecodeError::Unsupported => {
            AssetError::UnsupportedFormat
        }
        RasterDecodeError::Decode(message) => AssetError::Decode(message),
        RasterDecodeError::Empty => AssetError::Empty,
    })?;
    let (width, height) = image.dimensions();
    Ok((image.extension(), width, height))
}

/// Makes a file name safe as Markdown link text.
fn escape_label(label: &str) -> String {
    let mut out = String::with_capacity(label.len());
    for character in label.chars() {
        match character {
            '\\' | '[' | ']' | '<' | '>' | '*' | '_' | '`' | '&' => {
                out.push('\\');
                out.push(character);
            }
            '\n' | '\r' => out.push(' '),
            other => out.push(other),
        }
    }
    out
}

fn validate_directory(directory: &str) -> Result<(), AssetError> {
    if directory.is_empty() || directory.len() > 256 {
        return Err(AssetError::InvalidDirectory("expected 1–256 UTF-8 bytes"));
    }
    if directory.starts_with('/')
        || directory.contains('\\')
        || directory.contains('\0')
        || directory.chars().any(char::is_control)
    {
        return Err(AssetError::InvalidDirectory(
            "expected a relative path without separators or controls",
        ));
    }
    if directory
        .split('/')
        .any(|part| part.is_empty() || matches!(part, "." | ".."))
    {
        return Err(AssetError::InvalidDirectory(
            "empty, `.` and `..` components are not allowed",
        ));
    }
    Ok(())
}
