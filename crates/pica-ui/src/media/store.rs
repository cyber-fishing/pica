//! Bounded local-image loading. No function in this module performs network
//! access, and decoding is called only from the background executor.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs::File;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::RenderImage;
use image::{Frame, ImageFormat, ImageReader, Limits, Rgba};

pub(crate) use crate::math::Slot;

/// Maximum encoded bytes read for one image.
const MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;
/// Maximum width or height accepted from a decoder.
const MAX_DIMENSION: u32 = 8_192;
/// Maximum decoded allocation a decoder may make.
const MAX_DECODE_BYTES: u64 = 128 * 1024 * 1024;
/// Maximum total decoded RGBA bytes retained by one editor view.
const MAX_CACHE_BYTES: usize = 256 * 1024 * 1024;
/// Maximum finished entries, including zero-cost failures.
const MAX_CACHE_ENTRIES: usize = 256;
/// Maximum pixels in one decoded image.
const MAX_PIXELS: u64 = 32 * 1024 * 1024;

/// One local image. Raster decoding is independent of the display scale.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct MediaKey {
    /// Canonical workspace root, checked again by the loader.
    root: PathBuf,
    /// Lexically resolved candidate; it is not trusted until opened.
    path: PathBuf,
}

impl MediaKey {
    /// Creates a key for `path`, which must be resolved under `root` again
    /// immediately before reading.
    #[must_use]
    pub fn new(root: &Path, path: PathBuf) -> Self {
        Self {
            root: root.to_path_buf(),
            path,
        }
    }
}

/// A decoded local image ready for GPUI.
#[derive(Debug, PartialEq)]
pub struct MediaImage {
    /// Premultiplied BGRA pixels, the format GPUI paints.
    pub image: Arc<RenderImage>,
    /// Logical width: one source pixel is one logical pixel.
    pub width: f32,
    /// Logical height: one source pixel is one logical pixel.
    pub height: f32,
    /// Decoded RGBA bytes, used as the LRU weight.
    cost: usize,
}

/// Why a local image could not be loaded.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum MediaError {
    /// The real path escapes the workspace.
    #[error("image is outside the workspace")]
    OutsideWorkspace,
    /// The path is not a regular file or cannot be read.
    #[error("cannot read image: {0}")]
    Io(String),
    /// The encoded file is too large.
    #[error("image exceeds the encoded-byte limit")]
    FileTooLarge,
    /// The image format is not enabled for local preview.
    #[error("unsupported image format")]
    Unsupported,
    /// Decoding or a resource limit failed.
    #[error("cannot decode image: {0}")]
    Decode(String),
    /// A zero-sized image has no useful layout.
    #[error("image has zero width or height")]
    Empty,
}

struct Entry {
    slot: Slot<Arc<MediaImage>>,
    used: u64,
}

/// A single-flight LRU bounded by decoded bytes and finished entry count.
pub struct MediaStore {
    entries: RefCell<HashMap<MediaKey, Entry>>,
    requests: RefCell<Vec<MediaKey>>,
    clock: std::cell::Cell<u64>,
}

impl Default for MediaStore {
    fn default() -> Self {
        Self {
            entries: RefCell::new(HashMap::new()),
            requests: RefCell::new(Vec::new()),
            clock: std::cell::Cell::new(0),
        }
    }
}

impl MediaStore {
    /// Creates an empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Looks up `key`, queueing exactly one background load for an unknown key.
    pub(crate) fn lookup(&self, key: &MediaKey) -> Slot<Arc<MediaImage>> {
        self.clock.set(self.clock.get() + 1);
        let used = self.clock.get();
        let mut entries = self.entries.borrow_mut();
        if let Some(entry) = entries.get_mut(key) {
            entry.used = used;
            return entry.slot.clone();
        }
        entries.insert(
            key.clone(),
            Entry {
                slot: Slot::Pending,
                used,
            },
        );
        drop(entries);
        self.requests.borrow_mut().push(key.clone());
        Slot::Pending
    }

    /// Takes the loads requested since the last call.
    pub(crate) fn take_requests(&self) -> Vec<MediaKey> {
        std::mem::take(&mut *self.requests.borrow_mut())
    }

    /// Stores a completed load and evicts least-recently-used finished entries
    /// until both the decoded-byte and entry-count budgets hold. Pending
    /// images are never evicted.
    pub(crate) fn complete(&self, key: MediaKey, outcome: Result<MediaImage, MediaError>) {
        self.clock.set(self.clock.get() + 1);
        let slot = match outcome {
            Ok(image) => Slot::Ready(Arc::new(image)),
            Err(error) => Slot::Failed(Arc::from(error.to_string())),
        };
        self.entries.borrow_mut().insert(
            key,
            Entry {
                slot,
                used: self.clock.get(),
            },
        );
        self.evict_to_budget();
    }

    fn evict_to_budget(&self) {
        let mut entries = self.entries.borrow_mut();
        let mut bytes = cache_bytes(&entries);
        let mut finished = finished_entries(&entries);
        while bytes > MAX_CACHE_BYTES || finished > MAX_CACHE_ENTRIES {
            let oldest = entries
                .iter()
                .filter(|(_, entry)| !matches!(entry.slot, Slot::Pending))
                .min_by_key(|(_, entry)| entry.used)
                .map(|(key, _)| key.clone());
            let Some(key) = oldest else {
                break;
            };
            if let Some(removed) = entries.remove(&key) {
                if let Slot::Ready(image) = removed.slot {
                    bytes = bytes.saturating_sub(image.cost);
                }
                finished = finished.saturating_sub(1);
            }
        }
    }
}

fn cache_bytes(entries: &HashMap<MediaKey, Entry>) -> usize {
    entries
        .values()
        .map(|entry| match &entry.slot {
            Slot::Ready(image) => image.cost,
            _ => 0,
        })
        .sum()
}

fn finished_entries(entries: &HashMap<MediaKey, Entry>) -> usize {
    entries
        .values()
        .filter(|entry| !matches!(entry.slot, Slot::Pending))
        .count()
}

/// Canonicalises, reads and decodes a local image under explicit byte, pixel
/// and allocation limits. The canonical check happens immediately before the
/// open; as with the workspace's other file operations, an fd-relative
/// `O_NOFOLLOW` walk is still needed to close a symlink-swap race completely.
#[doc(hidden)]
pub fn load(key: &MediaKey) -> Result<MediaImage, MediaError> {
    let real =
        std::fs::canonicalize(&key.path).map_err(|error| MediaError::Io(error.to_string()))?;
    if !real.starts_with(&key.root) {
        return Err(MediaError::OutsideWorkspace);
    }
    let mut file = File::open(&real).map_err(|error| MediaError::Io(error.to_string()))?;
    let metadata = file
        .metadata()
        .map_err(|error| MediaError::Io(error.to_string()))?;
    if !metadata.is_file() {
        return Err(MediaError::Io("not a regular file".into()));
    }
    if metadata.len() > MAX_FILE_BYTES {
        return Err(MediaError::FileTooLarge);
    }
    let mut bytes = Vec::with_capacity(usize::try_from(metadata.len()).unwrap_or(0));
    file.by_ref()
        .take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| MediaError::Io(error.to_string()))?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(MediaError::FileTooLarge);
    }
    decode(&bytes)
}

fn decode(bytes: &[u8]) -> Result<MediaImage, MediaError> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|error| MediaError::Io(error.to_string()))?;
    if !matches!(
        reader.format(),
        Some(ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Gif | ImageFormat::WebP)
    ) {
        return Err(MediaError::Unsupported);
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    reader.limits(limits);
    let decoded = reader
        .decode()
        .map_err(|error| MediaError::Decode(error.to_string()))?;
    let (width, height) = (decoded.width(), decoded.height());
    if width == 0 || height == 0 {
        return Err(MediaError::Empty);
    }
    let pixels = u64::from(width) * u64::from(height);
    if pixels > MAX_PIXELS {
        return Err(MediaError::Decode("pixel limit exceeded".into()));
    }
    let mut rgba = decoded.to_rgba8();
    // GPUI expects premultiplied BGRA, while image gives straight RGBA.
    for pixel in rgba.pixels_mut() {
        let Rgba(mut channels) = *pixel;
        let alpha = u16::from(channels[3]);
        for channel in &mut channels[..3] {
            *channel = ((u16::from(*channel) * alpha + 127) / 255) as u8;
        }
        channels.swap(0, 2);
        *pixel = Rgba(channels);
    }
    let cost = rgba.as_raw().len();
    Ok(MediaImage {
        image: Arc::new(RenderImage::new(vec![Frame::new(rgba)])),
        width: width as f32,
        height: height as f32,
        cost,
    })
}

#[cfg(test)]
mod tests {
    use image::{ImageBuffer, Rgba};

    use super::*;

    fn png(width: u32, height: u32) -> Vec<u8> {
        let image = ImageBuffer::from_pixel(width, height, Rgba([255, 0, 0, 255]));
        let mut bytes = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image)
            .write_to(&mut bytes, ImageFormat::Png)
            .expect("PNG");
        bytes.into_inner()
    }

    #[test]
    fn decodes_a_png_and_converts_to_premultiplied_bgra() {
        let image = decode(&png(2, 3)).expect("decode");
        assert_eq!((image.width, image.height, image.cost), (2.0, 3.0, 24));
    }

    #[test]
    fn rejects_unknown_data() {
        assert!(matches!(
            decode(b"not an image"),
            Err(MediaError::Unsupported)
        ));
    }

    #[test]
    fn rejects_dimensions_beyond_the_decoder_limit() {
        let result = decode(&png(MAX_DIMENSION + 1, 1));
        assert!(matches!(result, Err(MediaError::Decode(_))));
    }

    #[test]
    fn rejects_an_oversized_file_before_reading_it() {
        let root = tempfile::tempdir().expect("root");
        let path = root.path().join("large.png");
        let file = File::create(&path).expect("file");
        file.set_len(MAX_FILE_BYTES + 1).expect("sparse file");
        let canonical_root = root.path().canonicalize().expect("canonical root");
        let key = MediaKey::new(&canonical_root, path);
        assert_eq!(load(&key), Err(MediaError::FileTooLarge));
    }

    #[test]
    fn failed_entries_are_bounded_without_evicting_pending_loads() {
        let store = MediaStore::new();
        let root = Path::new("/workspace");
        let pending = MediaKey::new(root, root.join("pending.png"));
        assert!(matches!(store.lookup(&pending), Slot::Pending));
        for index in 0..=MAX_CACHE_ENTRIES {
            let path = root.join(format!("missing-{index}.png"));
            store.complete(MediaKey::new(root, path), Err(MediaError::Unsupported));
        }
        let entries = store.entries.borrow();
        assert_eq!(finished_entries(&entries), MAX_CACHE_ENTRIES);
        assert!(matches!(
            entries.get(&pending).map(|e| &e.slot),
            Some(Slot::Pending)
        ));
    }

    #[test]
    fn a_symlink_cannot_escape_the_workspace() {
        #[cfg(unix)]
        {
            let root = tempfile::tempdir().expect("root");
            let outside = tempfile::tempdir().expect("outside");
            let target = outside.path().join("outside.png");
            std::fs::write(&target, png(1, 1)).expect("image");
            let link = root.path().join("link.png");
            std::os::unix::fs::symlink(&target, &link).expect("symlink");
            let key = MediaKey::new(root.path(), link);
            assert_eq!(load(&key), Err(MediaError::OutsideWorkspace));
        }
    }
}
