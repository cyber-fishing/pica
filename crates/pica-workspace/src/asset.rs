//! Content-addressed, bounded image imports for clipboard, drag-and-drop and
//! insert-image entry points. The store owns only filesystem configuration, so
//! it can be moved to a background executor without moving the document registry.

use std::fs::File;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

use image::{ImageFormat, ImageReader, Limits};
use sha2::{Digest, Sha256};

use crate::error::WorkspaceError;
use crate::path::WorkspacePath;
use crate::rename::{encode_path, relative_path};
use crate::session::{WorkspaceConfig, WorkspaceSession, shown};
use crate::visibility::Visibility;
use crate::{atomic, sandbox, tree};

/// Maximum encoded bytes accepted for one imported image (32 MiB).
pub const MAX_ASSET_BYTES: u64 = 32 * 1024 * 1024;
/// Maximum width or height accepted from an image decoder.
pub const MAX_ASSET_DIMENSION: u32 = 8_192;
/// Maximum decoded allocation made while validating an imported image.
const MAX_DECODE_BYTES: u64 = 128 * 1024 * 1024;
/// Maximum number of pixels in an imported image.
const MAX_PIXELS: u64 = 32 * 1024 * 1024;

/// The image formats an import accepts, each with the file extensions that
/// name it; the first is the one stored files get.
const IMPORTABLE_IMAGES: [(ImageFormat, &[&str]); 5] = [
    (ImageFormat::Png, &["png"]),
    (ImageFormat::Jpeg, &["jpg", "jpeg"]),
    (ImageFormat::Gif, &["gif"]),
    (ImageFormat::WebP, &["webp"]),
    (ImageFormat::Bmp, &["bmp"]),
];

/// Whether `path` has an extension of an image format [`AssetStore`] imports
/// (ASCII case-insensitive). The content is still validated on import.
#[must_use]
pub fn is_importable_image_path(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            IMPORTABLE_IMAGES
                .iter()
                .flat_map(|(_, extensions)| extensions.iter())
                .any(|known| extension.eq_ignore_ascii_case(known))
        })
}

/// A successfully imported image and the document-relative reference to it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredAsset {
    /// Workspace-relative path of the resource.
    pub path: WorkspacePath,
    /// Percent-encoded destination relative to the source document.
    pub destination: String,
    /// Complete Markdown image node ready for one paste transaction.
    pub markdown: String,
    /// Decoded image width in pixels.
    pub width: u32,
    /// Decoded image height in pixels.
    pub height: u32,
    /// Whether identical content already existed and no write was needed.
    pub reused: bool,
}

/// Why an image could not be imported.
#[derive(Debug, thiserror::Error)]
pub enum AssetError {
    /// The configured resource directory is not a safe relative path.
    #[error("invalid asset directory: {0}")]
    InvalidDirectory(&'static str),
    /// The image exceeds the encoded-byte budget.
    #[error("image exceeds the {MAX_ASSET_BYTES}-byte import limit")]
    TooLarge,
    /// The bytes are not a supported raster image.
    #[error("unsupported image; use PNG, JPEG, GIF, WebP or BMP")]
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
    /// Sandbox or atomic-I/O failure.
    #[error(transparent)]
    Workspace(#[from] WorkspaceError),
}

/// An owned workspace image importer safe to use on a background thread.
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
        let directory = sandbox::resolve(&root, directory)?;
        let absolute = directory
            .components()
            .fold(root.clone(), |path, part| path.join(part));
        if !Visibility::new(&root, &config).admits_chain(&absolute)
            || !tree::is_listed(&root, &config, &directory)?
        {
            return Err(AssetError::Ignored(directory));
        }
        Ok(Self {
            root,
            directory,
            config,
        })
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
        if bytes.len() as u64 > MAX_ASSET_BYTES {
            return Err(AssetError::TooLarge);
        }
        let (format, width, height) = validate_image(bytes)?;
        let digest = format!("{:x}", Sha256::digest(bytes));
        let extension = IMPORTABLE_IMAGES
            .iter()
            .find_map(|(known, extensions)| (*known == format).then(|| extensions[0]))
            .ok_or(AssetError::UnsupportedFormat)?;
        let name = format!("pica-{}.{}", &digest[..32], extension);
        let path = self.directory.join(&name);
        if !tree::is_listed(&self.root, &self.config, &path)? {
            return Err(AssetError::Ignored(path));
        }
        let real = sandbox::check_real(&self.root, &path, &shown(&path))?;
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
                if let Some(parent) = real.parent() {
                    std::fs::create_dir_all(parent)
                        .map_err(|error| WorkspaceError::from_io(shown(&path), error))?;
                }
                // Revalidate after creating missing parents, immediately before
                // the atomic write, just like the workspace's other file APIs.
                let real = sandbox::check_real(&self.root, &path, &shown(&path))?;
                atomic::write_atomic(&real, bytes)?;
                false
            }
            Err(error) => return Err(WorkspaceError::from_io(shown(&path), error).into()),
        };
        let relative = relative_path(document.parent().as_ref(), Some(&path));
        let destination = encode_path(&relative);
        Ok(StoredAsset {
            path,
            markdown: format!("![]({destination})"),
            destination,
            width,
            height,
            reused,
        })
    }

    /// Reads a user-selected image file with a hard byte cap and imports it.
    /// The source may be outside the workspace; only the destination is sandboxed.
    ///
    /// # Errors
    ///
    /// Returns the source I/O error or the errors of [`Self::import_bytes`].
    pub fn import_file(
        &self,
        document: &WorkspacePath,
        source: &Path,
    ) -> Result<StoredAsset, AssetError> {
        let file = File::open(source).map_err(|error| WorkspaceError::from_io(source, error))?;
        let metadata = file
            .metadata()
            .map_err(|error| WorkspaceError::from_io(source, error))?;
        if !metadata.is_file() {
            return Err(WorkspaceError::NotAFile {
                path: source.to_path_buf(),
            }
            .into());
        }
        if metadata.len() > MAX_ASSET_BYTES {
            return Err(AssetError::TooLarge);
        }
        let mut bytes = Vec::with_capacity(usize::try_from(metadata.len()).unwrap_or(0));
        file.take(MAX_ASSET_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| WorkspaceError::from_io(source, error))?;
        self.import_bytes(document, &bytes)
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

fn validate_image(bytes: &[u8]) -> Result<(ImageFormat, u32, u32), AssetError> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| AssetError::UnsupportedFormat)?;
    let format = reader
        .format()
        .filter(|format| IMPORTABLE_IMAGES.iter().any(|(known, _)| known == format))
        .ok_or(AssetError::UnsupportedFormat)?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_ASSET_DIMENSION);
    limits.max_image_height = Some(MAX_ASSET_DIMENSION);
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    reader.limits(limits);
    let decoded = reader
        .decode()
        .map_err(|error| AssetError::Decode(error.to_string()))?;
    let (width, height) = (decoded.width(), decoded.height());
    if width == 0 || height == 0 {
        return Err(AssetError::Empty);
    }
    if u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(AssetError::Decode("pixel limit exceeded".into()));
    }
    Ok((format, width, height))
}

#[cfg(test)]
mod tests {
    use image::{ImageBuffer, Rgba};

    use super::*;

    fn png(width: u32, height: u32, color: [u8; 4]) -> Vec<u8> {
        let image = ImageBuffer::from_pixel(width, height, Rgba(color));
        let mut bytes = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image)
            .write_to(&mut bytes, ImageFormat::Png)
            .expect("PNG");
        bytes.into_inner()
    }

    fn workspace() -> (tempfile::TempDir, WorkspaceSession, WorkspacePath) {
        let root = tempfile::tempdir().expect("root");
        std::fs::create_dir_all(root.path().join("notes")).expect("notes");
        std::fs::write(root.path().join("notes/doc.md"), "doc").expect("doc");
        let session =
            WorkspaceSession::open(root.path(), WorkspaceConfig::default()).expect("workspace");
        let document = session.resolve("notes/doc.md").expect("document");
        (root, session, document)
    }

    #[test]
    fn importable_image_paths_follow_the_store_formats() {
        for name in ["图 🙂.PNG", "a.jpg", "a.JPEG", "a.gif", "a.webp", "a.bmp"] {
            assert!(is_importable_image_path(Path::new(name)), "{name}");
        }
        for name in ["logo.svg", "notes.pdf", "png", "a.png.txt"] {
            assert!(!is_importable_image_path(Path::new(name)), "{name}");
        }
    }

    #[test]
    fn imports_are_content_addressed_atomic_relative_and_deduplicated() {
        let (root, session, document) = workspace();
        let store = session.asset_store("资源 files").expect("store");
        let bytes = png(3, 2, [1, 2, 3, 255]);
        let first = store.import_bytes(&document, &bytes).expect("import");
        assert_eq!((first.width, first.height), (3, 2));
        assert!(first.path.as_str().starts_with("资源 files/pica-"));
        assert!(first.destination.starts_with("../资源%20files/pica-"));
        assert_eq!(first.markdown, format!("![]({})", first.destination));
        assert!(!first.reused);
        assert_eq!(
            std::fs::read(root.path().join(first.path.as_str())).expect("stored"),
            bytes
        );
        let second = store.import_bytes(&document, &bytes).expect("duplicate");
        assert_eq!(second.path, first.path);
        assert!(second.reused);
        let names: Vec<_> = std::fs::read_dir(root.path().join("资源 files"))
            .expect("asset dir")
            .map(|entry| entry.expect("entry").file_name())
            .collect();
        assert_eq!(names.len(), 1, "no duplicate or temporary file: {names:?}");
    }

    #[test]
    fn an_existing_different_file_at_the_content_name_is_a_collision() {
        let (root, session, document) = workspace();
        let store = session.asset_store("assets").expect("store");
        let bytes = png(2, 2, [9, 8, 7, 255]);
        let imported = store.import_bytes(&document, &bytes).expect("import");
        std::fs::write(root.path().join(imported.path.as_str()), b"different").expect("replace");
        assert!(matches!(
            store.import_bytes(&document, &bytes),
            Err(AssetError::Collision(_))
        ));
        assert_eq!(
            std::fs::read(root.path().join(imported.path.as_str())).expect("existing"),
            b"different"
        );
    }

    #[test]
    fn ignored_hidden_and_escaping_directories_are_refused_before_writing() {
        let (root, session, document) = workspace();
        std::fs::write(root.path().join(".gitignore"), "assets/\n").expect("ignore");
        assert!(matches!(
            session.asset_store("assets"),
            Err(AssetError::Ignored(_))
        ));
        for directory in ["", "/tmp", "../outside", "a//b", "a\\b", "."] {
            assert!(session.asset_store(directory).is_err(), "{directory}");
        }
        assert!(!root.path().join("assets").exists());
        assert!(!root.path().join("outside").exists());
        let store = session.asset_store("images").expect("valid store");
        assert!(
            store
                .import_file(&document, Path::new("missing.png"))
                .is_err()
        );
    }

    #[test]
    fn invalid_excessive_and_mismatched_images_are_errors() {
        let (_root, session, document) = workspace();
        let store = session.asset_store("assets").expect("store");
        assert!(matches!(
            store.import_bytes(&document, b"<svg><script>alert(1)</script></svg>"),
            Err(AssetError::UnsupportedFormat)
        ));
        assert!(matches!(
            store.import_bytes(&document, &vec![0; MAX_ASSET_BYTES as usize + 1]),
            Err(AssetError::TooLarge)
        ));
        assert!(matches!(
            store.import_bytes(&document, &png(MAX_ASSET_DIMENSION + 1, 1, [0, 0, 0, 255])),
            Err(AssetError::Decode(_))
        ));
        assert!(!session.root().join("assets").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_resource_directory_symlink_cannot_escape_the_workspace() {
        use std::os::unix::fs::symlink;

        let (root, session, document) = workspace();
        let outside = tempfile::tempdir().expect("outside");
        let store = session.asset_store("assets").expect("store before swap");
        symlink(outside.path(), root.path().join("assets")).expect("symlink");
        assert!(matches!(
            store.import_bytes(&document, &png(1, 1, [0, 0, 0, 255])),
            Err(AssetError::Ignored(_))
                | Err(AssetError::Workspace(
                    WorkspaceError::OutsideWorkspace { .. }
                ))
        ));
    }
}
