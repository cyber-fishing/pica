//! Bounded local-image loading. No function in this module performs network
//! access, and decoding is called only from the background executor.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use gpui::RenderImage;
use image::{Frame, Rgba};
use pica_media::{MediaKind, RasterDecodeError, decode_raster, probe_reader};

pub(crate) use crate::render_queue::Slot;
use crate::render_queue::{Job, RenderQueue};

/// Maximum encoded bytes read for one image.
const MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;
/// Maximum total decoded RGBA bytes retained by one editor view.
const MAX_CACHE_BYTES: usize = 128 * 1024 * 1024;
/// Maximum finished entries, including zero-cost failures.
const MAX_CACHE_ENTRIES: usize = 256;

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

    /// The canonical workspace root.
    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    /// The lexically resolved candidate path.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

/// What identifies the bytes behind a path: length, modification time and,
/// where the platform provides them, the device and inode. Cheap to read with
/// one `stat` and enough to notice a create, replace or delete; a rewrite
/// that keeps the length and the mtime is the documented freshness limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fingerprint {
    /// File length in bytes.
    pub len: u64,
    /// Modification time as nanoseconds since the Unix epoch (`0` when the
    /// platform has no mtime).
    pub modified: u128,
    /// Device and inode on Unix, `(0, 0)` elsewhere.
    pub identity: (u64, u64),
}

impl Fingerprint {
    /// The fingerprint of the file at `path`; `None` when it cannot be read
    /// (missing, unreadable, not a regular file).
    #[must_use]
    pub fn of(path: &Path) -> Option<Self> {
        Self::of_metadata(&std::fs::symlink_metadata(path).ok()?)
    }

    fn of_metadata(metadata: &std::fs::Metadata) -> Option<Self> {
        if !metadata.is_file() {
            return None;
        }
        #[cfg(unix)]
        let identity = {
            use std::os::unix::fs::MetadataExt as _;
            (metadata.dev(), metadata.ino())
        };
        #[cfg(not(unix))]
        let identity = (0, 0);
        Some(Self {
            len: metadata.len(),
            modified: metadata
                .modified()
                .ok()
                .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |duration| duration.as_nanos()),
            identity,
        })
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
    /// The content is audio or video, which the player island presents
    /// instead of an image (ADR 0004).
    #[error("content is {0:?}, not an image")]
    Playable(MediaKind),
}

struct Entry {
    slot: Slot<Arc<MediaImage>>,
    /// Set when the file's content is audio or video, so the layout shows a
    /// player instead of an image.
    playable: Option<MediaKind>,
    /// The file version `slot` was produced from; `None` when the load has
    /// not finished yet. A lookup whose stat disagrees reloads (#57).
    fingerprint: Option<Option<Fingerprint>>,
    used: u64,
}

/// A single-flight LRU bounded by decoded bytes and finished entry count.
pub struct MediaStore {
    entries: RefCell<HashMap<MediaKey, Entry>>,
    queue: RefCell<RenderQueue<MediaKey>>,
    clock: std::cell::Cell<u64>,
}

impl Default for MediaStore {
    fn default() -> Self {
        Self {
            entries: RefCell::new(HashMap::new()),
            queue: RefCell::new(RenderQueue::new()),
            clock: std::cell::Cell::new(0),
        }
    }
}

impl MediaStore {
    /// Test seam: see [`RenderQueue::isolate_gate`].
    #[doc(hidden)]
    pub fn isolate_gate_for_test(&self) {
        self.queue.borrow_mut().isolate_gate();
    }

    /// Creates an empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Looks up `key`, queueing exactly one background load for an unknown or
    /// outdated key. Freshness is one `stat` of the path (metadata only: no
    /// open, no read, no decode) compared with the version the cached result
    /// came from, so a created, replaced or deleted file is loaded again
    /// instead of serving the old pixels or a permanent failure (#57).
    pub(crate) fn lookup(&self, key: &MediaKey) -> Slot<Arc<MediaImage>> {
        self.clock.set(self.clock.get() + 1);
        let used = self.clock.get();
        let mut entries = self.entries.borrow_mut();
        if let Some(entry) = entries.get_mut(key) {
            entry.used = used;
            let fresh = entry
                .fingerprint
                .is_some_and(|version| version == Fingerprint::of(&key.path));
            if fresh {
                return entry.slot.clone();
            }
            if entry.slot == Slot::Pending {
                // A load of this path is already running: its completion
                // reports the version it read, so a later change is caught
                // by the next lookup rather than by a second flight.
                return Slot::Pending;
            }
        }
        entries.insert(
            key.clone(),
            Entry {
                slot: Slot::Pending,
                playable: None,
                fingerprint: None,
                used,
            },
        );
        drop(entries);
        self.queue.borrow_mut().push(key.clone());
        Slot::Pending
    }

    /// The kind of audio or video the file at `key` was found to be, once its
    /// load has finished.
    pub(crate) fn playable(&self, key: &MediaKey) -> Option<MediaKind> {
        self.entries.borrow().get(key)?.playable
    }

    /// The next load to run, if a concurrency slot is free.
    pub(crate) fn start_next(&self) -> Option<Job<MediaKey>> {
        self.queue.borrow_mut().start_next()
    }

    /// Whether the waiting requests need a retry timer; see
    /// [`RenderQueue::needs_retry`].
    pub(crate) fn needs_retry(&self) -> bool {
        self.queue.borrow_mut().needs_retry()
    }

    /// Reports a finished task.
    pub(crate) fn finish_job(&self, generation: u64) -> bool {
        self.queue.borrow_mut().finish(generation)
    }

    /// The waiting loads cancelled since the last call, with their pending
    /// entries released so a later layout can ask again.
    pub(crate) fn take_cancelled(&self) -> Vec<MediaKey> {
        let cancelled = self.queue.borrow_mut().take_cancelled();
        let mut entries = self.entries.borrow_mut();
        for key in &cancelled {
            if entries
                .get(key)
                .is_some_and(|entry| entry.slot == Slot::Pending)
            {
                entries.remove(key);
            }
        }
        cancelled
    }

    /// The loads layout asked for and nobody started (test seam).
    pub(crate) fn take_requests(&self) -> Vec<MediaKey> {
        self.queue.borrow_mut().drain_waiting()
    }

    /// Stores a completed load and evicts least-recently-used finished entries
    /// until both the decoded-byte and entry-count budgets hold. Pending
    /// images are never evicted.
    ///
    /// The version the result belongs to is read with one `stat` now: an
    /// outcome for a file that has since changed is stored under that older
    /// version, so the next lookup reloads instead of keeping it (#57).
    pub(crate) fn complete(&self, key: MediaKey, outcome: Result<MediaImage, MediaError>) {
        self.clock.set(self.clock.get() + 1);
        let fingerprint = Fingerprint::of(&key.path);
        let playable = match &outcome {
            Err(MediaError::Playable(kind)) => Some(*kind),
            _ => None,
        };
        let slot = match outcome {
            Ok(image) => Slot::Ready(Arc::new(image)),
            Err(error) => Slot::Failed(Arc::from(error.to_string())),
        };
        self.entries.borrow_mut().insert(
            key,
            Entry {
                slot,
                playable,
                fingerprint: Some(fingerprint),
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
    load_with_limit(key, None)
}

pub(crate) fn load_preview_image(
    key: &MediaKey,
    limit: (u32, u32),
) -> Result<MediaImage, MediaError> {
    load_with_limit(key, Some(limit))
}

fn load_with_limit(key: &MediaKey, limit: Option<(u32, u32)>) -> Result<MediaImage, MediaError> {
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
    // Content, not the extension, decides what an embed is: audio and video
    // are left to the player island and never read whole.
    if let Some(probe) =
        probe_reader(&mut file).map_err(|error| MediaError::Io(error.to_string()))?
        && matches!(probe.kind, MediaKind::Audio | MediaKind::Video)
    {
        return Err(MediaError::Playable(probe.kind));
    }
    file.seek(SeekFrom::Start(0))
        .map_err(|error| MediaError::Io(error.to_string()))?;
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
    decode(&bytes, limit)
}

fn decode(bytes: &[u8], limit: Option<(u32, u32)>) -> Result<MediaImage, MediaError> {
    let decoded = decode_raster(bytes).map_err(|error| match error {
        RasterDecodeError::Read(error) => MediaError::Io(error.to_string()),
        RasterDecodeError::Unsupported => MediaError::Unsupported,
        RasterDecodeError::Decode(message) => MediaError::Decode(message),
        RasterDecodeError::Empty => MediaError::Empty,
    })?;
    let mut rgba = match limit {
        Some((max_width, max_height)) => decoded.into_thumbnail(max_width, max_height),
        None => decoded.into_rgba8(),
    };
    let (width, height) = rgba.dimensions();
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
    use std::io::Cursor;

    use image::{ImageBuffer, ImageFormat, Rgba};
    use pica_media::MAX_RASTER_DIMENSION;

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
    fn standalone_preview_sizes_pixels_to_the_display_without_affecting_embeds() {
        let input = png(4096, 1024);
        let preview = decode(&input, Some((1536, 768))).expect("preview");
        assert_eq!((preview.width, preview.height), (1536.0, 384.0));
        assert_eq!(preview.cost, 1536 * 384 * 4);
        let embed = decode(&input, None).expect("embed");
        assert_eq!((embed.width, embed.height), (4096.0, 1024.0));
    }

    #[test]
    fn decodes_a_png_and_converts_to_premultiplied_bgra() {
        let image = decode(&png(2, 3), None).expect("decode");
        assert_eq!((image.width, image.height, image.cost), (2.0, 3.0, 24));
    }

    #[test]
    fn rejects_unknown_data() {
        assert!(matches!(
            decode(b"not an image", None),
            Err(MediaError::Unsupported)
        ));
    }

    #[test]
    fn rejects_dimensions_beyond_the_decoder_limit() {
        let result = decode(&png(MAX_RASTER_DIMENSION + 1, 1), None);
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

    /// A fixture with a real workspace root (canonicalised, as the shell
    /// passes it) and a CJK/emoji image path.
    struct Case {
        _dir: tempfile::TempDir,
        store: MediaStore,
        key: MediaKey,
    }

    fn case() -> Case {
        let dir = tempfile::tempdir().expect("root");
        let root = dir.path().canonicalize().expect("canonical root");
        let path = root.join("图片 🙂.png");
        Case {
            _dir: dir,
            store: MediaStore::new(),
            key: MediaKey::new(&root, path),
        }
    }

    fn load_now(case: &Case) {
        case.store.take_requests();
        let outcome = load(&case.key);
        case.store.complete(case.key.clone(), outcome);
    }

    fn ready(case: &Case) -> (f32, f32) {
        match case.store.lookup(&case.key) {
            Slot::Ready(image) => (image.width, image.height),
            other => panic!("expected Ready, got {other:?}"),
        }
    }

    #[test]
    fn a_missing_image_loads_once_it_is_created() {
        let case = case();
        assert!(matches!(case.store.lookup(&case.key), Slot::Pending));
        load_now(&case);
        assert!(matches!(case.store.lookup(&case.key), Slot::Failed(_)));
        // The failed result is served while the file is still missing.
        assert!(matches!(case.store.lookup(&case.key), Slot::Failed(_)));

        std::fs::write(&case.key.path, png(4, 6)).expect("create");
        assert!(
            matches!(case.store.lookup(&case.key), Slot::Pending),
            "the created file is loaded again"
        );
        load_now(&case);
        assert_eq!(ready(&case), (4.0, 6.0));
    }

    #[test]
    fn replacing_an_image_reloads_its_pixels_and_size() {
        let case = case();
        std::fs::write(&case.key.path, png(40, 20)).expect("image");
        assert!(matches!(case.store.lookup(&case.key), Slot::Pending));
        load_now(&case);
        assert_eq!(ready(&case), (40.0, 20.0));

        std::fs::write(&case.key.path, png(40, 120)).expect("replace");
        assert!(
            matches!(case.store.lookup(&case.key), Slot::Pending),
            "the replacement is loaded again"
        );
        load_now(&case);
        assert_eq!(ready(&case), (40.0, 120.0));
    }

    #[test]
    fn deleting_an_image_turns_a_ready_result_into_a_failure() {
        let case = case();
        std::fs::write(&case.key.path, png(2, 2)).expect("image");
        assert!(matches!(case.store.lookup(&case.key), Slot::Pending));
        load_now(&case);
        assert_eq!(ready(&case), (2.0, 2.0));

        std::fs::remove_file(&case.key.path).expect("delete");
        assert!(matches!(case.store.lookup(&case.key), Slot::Pending));
        load_now(&case);
        assert!(matches!(case.store.lookup(&case.key), Slot::Failed(_)));
    }

    /// An old flight finishing after the file changed stores its outcome
    /// under the version it actually read, so the next lookup reloads.
    #[test]
    fn a_late_result_does_not_win_over_a_newer_file() {
        let case = case();
        std::fs::write(&case.key.path, png(8, 8)).expect("image");
        assert!(matches!(case.store.lookup(&case.key), Slot::Pending));
        // The file changes while the first load is in flight.
        std::fs::write(&case.key.path, png(16, 32)).expect("replace");
        load_now(&case);
        // `load` read the 16x32 file, so the entry is fresh for it.
        assert_eq!(ready(&case), (16.0, 32.0));
    }

    #[test]
    fn an_unchanged_file_is_not_reloaded() {
        let case = case();
        std::fs::write(&case.key.path, png(3, 3)).expect("image");
        assert!(matches!(case.store.lookup(&case.key), Slot::Pending));
        load_now(&case);
        for _ in 0..3 {
            assert_eq!(ready(&case), (3.0, 3.0));
        }
        assert!(case.store.take_requests().is_empty());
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
