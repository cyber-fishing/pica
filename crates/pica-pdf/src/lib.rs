//! Headless PDF loading, page geometry and CPU rasterisation.
//!
//! A PDF is a read-only workspace resource, not a Markdown document. This
//! crate deliberately knows nothing about GPUI, `Rope`, diagnostics or the
//! Markdown CST. The UI resolves workspace visibility and calls [`load`],
//! which checks the real path again immediately before reading it.

use std::fmt;
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::{LoadPdfError, Pdf};
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{PixmapSettings, RenderCache, RenderSettings};

mod links;
mod text;

pub use links::{
    LinkTarget, MAX_ANNOTATIONS_PER_PAGE, MAX_LINKS_PER_PAGE, MAX_NAME_TREE_DEPTH,
    MAX_NAME_TREE_VISITS, MAX_NAME_VISITS_PER_PAGE, MAX_URI_BYTES, PdfLink,
};

pub use text::{
    Frame, MAX_CHARS_PER_GLYPH, MAX_CHARS_PER_PAGE, MAX_CONTENT_BYTES, MAX_GLYPHS_PER_PAGE,
    PageText, TextChar, TextLine, TextPosition, TextRect, TextSelection, find_all,
};

/// Maximum encoded bytes read for one PDF.
pub const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
/// Maximum pixels in one rasterised page.
pub const MAX_PAGE_PIXELS: u64 = 16 * 1024 * 1024;
/// Maximum width or height of one rasterised page.
pub const MAX_PAGE_DIMENSION: f32 = 16_384.0;

/// Rotation-aware dimensions of one page, in PDF points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageInfo {
    /// Width after applying the page's rotation and crop box.
    pub width: f32,
    /// Height after applying the page's rotation and crop box.
    pub height: f32,
}

/// The file version a parsed PDF came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileVersion {
    /// File length in bytes.
    pub len: u64,
    /// Modification time in nanoseconds since the Unix epoch, or zero.
    pub modified: u128,
    /// Device and inode on Unix; `(0, 0)` on other platforms.
    pub identity: (u64, u64),
}

impl FileVersion {
    /// Reads the current version of a regular file.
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

/// A parsed PDF whose shared bytes and page tree can cross worker threads.
#[derive(Clone)]
pub struct PdfDocument {
    pdf: Arc<Pdf>,
    pages: Arc<[PageInfo]>,
    version: Option<FileVersion>,
    text_cache: text::TextCache,
    page_ids: links::PageIds,
    link_cache: links::LinkCache,
    name_cache: links::NameCache,
}

impl fmt::Debug for PdfDocument {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PdfDocument")
            .field("pages", &self.pages)
            .field("version", &self.version)
            .finish_non_exhaustive()
    }
}

/// One rasterised page. Pixels are RGBA8 over an opaque white background, so
/// no alpha conversion is needed before the UI converts RGBA to BGRA.
#[derive(Clone, Debug, PartialEq)]
pub struct RasterPage {
    /// Zero-based page index.
    pub page: usize,
    /// Raster width in pixels.
    pub width: u32,
    /// Raster height in pixels.
    pub height: u32,
    /// Scale from PDF points to raster pixels.
    pub scale: f32,
    /// Tightly packed RGBA8 pixels.
    pub pixels: Arc<Vec<u8>>,
}

impl RasterPage {
    /// Decoded byte weight, used by the UI cache.
    #[must_use]
    pub fn cost(&self) -> usize {
        self.pixels.len()
    }
}

/// A PDF load or render failure. These errors never expose a page-level
/// panic or an unbounded allocation to the caller.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PdfError {
    /// The real path escaped the workspace root.
    #[error("PDF is outside the workspace")]
    OutsideWorkspace,
    /// The path could not be read as a regular file.
    #[error("cannot read PDF: {0}")]
    Io(String),
    /// The encoded file exceeds [`MAX_FILE_BYTES`].
    #[error("PDF exceeds the {MAX_FILE_BYTES}-byte limit")]
    FileTooLarge,
    /// The input is not a PDF this parser accepts.
    #[error("invalid or unsupported PDF")]
    Invalid,
    /// Password-protected files are not supported yet.
    #[error("encrypted PDF files are not supported")]
    Encrypted,
    /// A parsed document has no pages.
    #[error("PDF has no pages")]
    Empty,
    /// A zero-based page index does not exist.
    #[error("PDF page {0} does not exist")]
    PageOutOfBounds(usize),
    /// The scale is not finite and positive.
    #[error("PDF render scale must be finite and positive")]
    InvalidScale,
    /// The requested raster would exceed [`MAX_PAGE_DIMENSION`].
    #[error("PDF page exceeds the raster dimension limit")]
    DimensionsTooLarge,
    /// The requested raster would exceed [`MAX_PAGE_PIXELS`].
    #[error("PDF page exceeds the raster pixel limit")]
    TooManyPixels,
}

/// Reads and parses a PDF beneath `root`.
///
/// `path` may be the sandbox's already-resolved real path, but canonicalisation
/// and the root check are deliberately repeated here at the point of use. As
/// with the other workspace file operations, an fd-relative `O_NOFOLLOW` walk
/// would be needed to close a simultaneous symlink-swap race completely.
///
/// # Errors
///
/// Returns a structured error for an escaping path, I/O failure, oversized,
/// damaged, encrypted or empty document. No more than [`MAX_FILE_BYTES`] are
/// read or retained.
pub fn load(root: &Path, path: &Path) -> Result<PdfDocument, PdfError> {
    load_unless_cancelled(root, path, || false)?.ok_or(PdfError::Invalid)
}

/// Loads a PDF with cancellation between read chunks and at parse boundaries.
///
/// # Errors
///
/// Returns the same file and parse errors as [`load`].
pub fn load_unless_cancelled(
    root: &Path,
    path: &Path,
    cancelled: impl Fn() -> bool,
) -> Result<Option<PdfDocument>, PdfError> {
    if cancelled() {
        return Ok(None);
    }
    let root = std::fs::canonicalize(root).map_err(|error| PdfError::Io(error.to_string()))?;
    let real = std::fs::canonicalize(path).map_err(|error| PdfError::Io(error.to_string()))?;
    if !real.starts_with(&root) {
        return Err(PdfError::OutsideWorkspace);
    }
    // Check file type via `stat` before `File::open` so a Unix FIFO (named pipe)
    // inside the workspace cannot permanently block the worker thread in open().
    let pre_metadata = std::fs::metadata(&real).map_err(|error| PdfError::Io(error.to_string()))?;
    if !pre_metadata.is_file() {
        return Err(PdfError::Io("not a regular file".into()));
    }
    let file = File::open(&real).map_err(|error| PdfError::Io(error.to_string()))?;
    let metadata = file
        .metadata()
        .map_err(|error| PdfError::Io(error.to_string()))?;
    if !metadata.is_file() {
        return Err(PdfError::Io("not a regular file".into()));
    }
    if metadata.len() > MAX_FILE_BYTES {
        return Err(PdfError::FileTooLarge);
    }
    let mut bytes = Vec::with_capacity(usize::try_from(metadata.len()).unwrap_or(0));
    let mut file = file.take(MAX_FILE_BYTES + 1);
    let mut chunk = [0; 32 * 1024];
    loop {
        if cancelled() {
            return Ok(None);
        }
        match file.read(&mut chunk) {
            Ok(0) => break,
            Ok(size) => bytes.extend_from_slice(&chunk[..size]),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(PdfError::Io(error.to_string())),
        }
    }
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(PdfError::FileTooLarge);
    }
    let version = FileVersion::of_metadata(&metadata);
    parse_with_version(Arc::new(bytes), version, cancelled)
}

/// Parses in-memory PDF bytes. Useful for headless tests and callers that
/// already performed their own bounded I/O.
///
/// # Errors
///
/// Returns [`PdfError::Invalid`], [`PdfError::Encrypted`] or
/// [`PdfError::Empty`] when the bytes do not describe a readable document.
pub fn parse(bytes: Arc<Vec<u8>>) -> Result<PdfDocument, PdfError> {
    parse_with_version(bytes, None, || false)?.ok_or(PdfError::Invalid)
}

fn parse_with_version(
    bytes: Arc<Vec<u8>>,
    version: Option<FileVersion>,
    cancelled: impl Fn() -> bool,
) -> Result<Option<PdfDocument>, PdfError> {
    if cancelled() {
        return Ok(None);
    }
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(PdfError::FileTooLarge);
    }
    let pdf = Pdf::new(bytes).map_err(|error| match error {
        LoadPdfError::Decryption(_) => PdfError::Encrypted,
        LoadPdfError::Invalid => PdfError::Invalid,
    })?;
    let pages: Vec<PageInfo> = pdf
        .pages()
        .iter()
        .take_while(|_| !cancelled())
        .map(|page| {
            let (width, height) = page.render_dimensions();
            PageInfo { width, height }
        })
        .collect();
    if cancelled() {
        return Ok(None);
    }
    if pages.is_empty() {
        return Err(PdfError::Empty);
    }
    let page_ids = links::page_ids(&pdf);
    Ok((!cancelled()).then(|| PdfDocument {
        pdf: Arc::new(pdf),
        pages: pages.into(),
        version,
        text_cache: text::TextCache::new(),
        page_ids,
        link_cache: links::LinkCache::default(),
        name_cache: links::NameCache::default(),
    }))
}

impl PdfDocument {
    /// Number of pages.
    #[must_use]
    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    /// Rotation-aware page geometry in document order.
    #[must_use]
    pub fn pages(&self) -> &[PageInfo] {
        &self.pages
    }

    /// The version read from disk, or `None` for in-memory input.
    #[must_use]
    pub fn version(&self) -> Option<FileVersion> {
        self.version
    }

    /// Rasterises one zero-based page at `scale` on the calling thread.
    /// Callers should run this on a background executor.
    ///
    /// # Errors
    ///
    /// Returns an error before allocating when the index or scale is invalid,
    /// or the requested bitmap exceeds the dimension or pixel limits.
    pub fn render_page(&self, index: usize, scale: f32) -> Result<RasterPage, PdfError> {
        let info = self
            .pages
            .get(index)
            .ok_or(PdfError::PageOutOfBounds(index))?;
        if !scale.is_finite() || scale <= 0.0 {
            return Err(PdfError::InvalidScale);
        }
        let width = info.width * scale;
        let height = info.height * scale;
        if !width.is_finite()
            || !height.is_finite()
            || width < 1.0
            || height < 1.0
            || width > MAX_PAGE_DIMENSION
            || height > MAX_PAGE_DIMENSION
        {
            return Err(PdfError::DimensionsTooLarge);
        }
        let pixels = (width.ceil() as u64).saturating_mul(height.ceil() as u64);
        if pixels > MAX_PAGE_PIXELS {
            return Err(PdfError::TooManyPixels);
        }
        let pdf_page = self
            .pdf
            .pages()
            .get(index)
            .ok_or(PdfError::PageOutOfBounds(index))?;
        let pixmap = hayro::render(
            pdf_page,
            &RenderCache::new(),
            &InterpreterSettings::default(),
            &RenderSettings::default(),
            &PixmapSettings {
                x_scale: scale,
                y_scale: scale,
                bg_color: WHITE,
            },
        );
        let width = u32::from(pixmap.width());
        let height = u32::from(pixmap.height());
        let pixels = pixmap.data_as_u8_slice().to_vec();
        let expected = width as usize * height as usize * 4;
        if pixels.len() != expected {
            return Err(PdfError::Invalid);
        }
        Ok(RasterPage {
            page: index,
            width,
            height,
            scale,
            pixels: Arc::new(pixels),
        })
    }
}

/// Geometry of a continuously scrolled PDF. All values are logical pixels;
/// this module uses `f32` rather than GPUI types so layout is headlessly
/// testable and cannot become a second editor coordinate system.
#[derive(Clone, Debug, PartialEq)]
pub struct ContinuousLayout {
    /// Top offset and scaled size of each page.
    pub pages: Vec<PageLayout>,
    /// Total scrollable content height.
    pub content_height: f32,
}

/// The vertical slot reserved for one page.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageLayout {
    /// Distance from the content top to the page top.
    pub top: f32,
    /// Scaled page width.
    pub width: f32,
    /// Scaled page height.
    pub height: f32,
}

impl ContinuousLayout {
    /// Fits every page to `width`, preserving its aspect ratio. `gap` is both
    /// the space above the first page and between pages.
    #[must_use]
    pub fn new(pages: &[PageInfo], width: f32, gap: f32) -> Self {
        const MAX_LAYOUT_COORD: f32 = 1e12;
        let width = finite_nonnegative(width).min(MAX_LAYOUT_COORD);
        let gap = finite_nonnegative(gap).min(MAX_LAYOUT_COORD);
        let mut top = gap;
        let mut laid_out = Vec::with_capacity(pages.len());
        for page in pages {
            let scale = if page.width.is_finite() && page.width > 0.0 {
                width / page.width
            } else {
                1.0
            };
            let height = if page.height.is_finite() && page.height > 0.0 {
                finite_nonnegative(page.height * scale).min(MAX_LAYOUT_COORD)
            } else {
                0.0
            };
            laid_out.push(PageLayout { top, width, height });
            let next = top + height + gap;
            top = if next.is_finite() {
                next.min(MAX_LAYOUT_COORD)
            } else {
                MAX_LAYOUT_COORD
            };
        }
        Self {
            pages: laid_out,
            content_height: top,
        }
    }

    /// The inclusive range of pages intersecting the viewport, expanded by
    /// `overscan` on each side. Empty input or a viewport strictly inside an
    /// inter-page gap has no intersecting page range.
    #[must_use]
    pub fn visible_range(
        &self,
        scroll_top: f32,
        viewport_height: f32,
        overscan: usize,
    ) -> Option<std::ops::RangeInclusive<usize>> {
        if self.pages.is_empty() {
            return None;
        }
        let scroll_top = finite_nonnegative(scroll_top);
        let bottom = scroll_top + finite_nonnegative(viewport_height);
        let first = self
            .pages
            .iter()
            .position(|page| page.top + page.height >= scroll_top)
            .unwrap_or(self.pages.len() - 1);
        let last = self
            .pages
            .iter()
            .rposition(|page| page.top <= bottom)
            .unwrap_or(first);
        if first > last {
            return None;
        }
        Some(
            first.saturating_sub(overscan)
                ..=last.saturating_add(overscan).min(self.pages.len() - 1),
        )
    }

    /// The page at the viewport centre, clamped to the document.
    #[must_use]
    pub fn page_at_center(&self, scroll_top: f32, viewport_height: f32) -> Option<usize> {
        if self.pages.is_empty() {
            return None;
        }
        let center = finite_nonnegative(scroll_top) + finite_nonnegative(viewport_height) / 2.0;
        self.pages
            .iter()
            .position(|page| center >= page.top && center < page.top + page.height)
            .or_else(|| self.pages.iter().rposition(|page| page.top <= center))
            .or(Some(0))
    }

    /// A page together with its relative offset within that page. This anchor
    /// survives a width change without jumping to another reading position.
    #[must_use]
    pub fn anchor(&self, scroll_top: f32) -> ScrollAnchor {
        let scroll_top = finite_nonnegative(scroll_top);
        let Some((index, page)) = self
            .pages
            .iter()
            .enumerate()
            .find(|(_, page)| scroll_top < page.top + page.height)
            .or_else(|| self.pages.iter().enumerate().next_back())
        else {
            return ScrollAnchor {
                page: 0,
                relative: 0.0,
            };
        };
        let relative = if page.height > 0.0 {
            ((scroll_top - page.top) / page.height).clamp(0.0, 1.0)
        } else {
            0.0
        };
        ScrollAnchor {
            page: index,
            relative,
        }
    }

    /// Scroll offset of a page's top.
    #[must_use]
    pub fn page_top(&self, page: usize) -> Option<f32> {
        self.pages.get(page).map(|page| page.top)
    }

    /// Restores a previously captured anchor after a resize.
    #[must_use]
    pub fn restore(&self, anchor: ScrollAnchor) -> f32 {
        self.pages.get(anchor.page).map_or(0.0, |page| {
            finite_nonnegative(page.top + page.height * anchor.relative.clamp(0.0, 1.0))
        })
    }
}

/// A stable position within one page.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScrollAnchor {
    /// Zero-based page index.
    pub page: usize,
    /// Relative distance from the page top, in `0.0..=1.0`.
    pub relative: f32,
}

fn finite_nonnegative(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}
