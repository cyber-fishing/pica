//! The text layer of a PDF: per-page characters with page-space boxes, grouped
//! into lines in reading order.
//!
//! Extraction is lazy and per page ([`PdfDocument::page_text`]); results are
//! kept in a bounded cache so selection, copy and search share them. Nothing
//! here knows about GPUI: the UI converts pointer positions to page space and
//! asks this module what is under them.

mod cache;
mod extract;
mod geometry;
mod layout;
mod query;
mod search;
mod selection;

use std::ops::Range;
use std::sync::Arc;

use crate::{PdfDocument, PdfError};
pub use extract::{
    MAX_CHARS_PER_GLYPH, MAX_CHARS_PER_PAGE, MAX_CONTENT_BYTES, MAX_GLYPHS_PER_PAGE,
};
pub use geometry::{Frame, TextRect};
pub use search::find_all;
pub use selection::{TextPosition, TextSelection};

pub(crate) use cache::TextCache;

/// One character of a page and its box in page space. Spaces inserted
/// between words have the box of the gap.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextChar {
    /// The character.
    pub ch: char,
    /// Its box.
    pub rect: TextRect,
}

/// A run of characters on one baseline.
#[derive(Clone, Debug, PartialEq)]
pub struct TextLine {
    /// The characters of this line, as indices into [`PageText::chars`].
    pub range: Range<usize>,
    /// The union of the line's character boxes.
    pub rect: TextRect,
    /// The direction the line reads in.
    pub frame: Frame,
}

/// The text of one page: characters in reading order and their lines.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PageText {
    chars: Vec<TextChar>,
    lines: Vec<TextLine>,
}

impl PageText {
    pub(crate) fn new(chars: Vec<TextChar>, lines: Vec<TextLine>) -> Self {
        Self { chars, lines }
    }

    /// Every character in reading order.
    #[must_use]
    pub fn chars(&self) -> &[TextChar] {
        &self.chars
    }

    /// Lines in reading order; their ranges tile [`PageText::chars`].
    #[must_use]
    pub fn lines(&self) -> &[TextLine] {
        &self.lines
    }

    /// Number of characters.
    #[must_use]
    pub fn len(&self) -> usize {
        self.chars.len()
    }

    /// Whether the page has no extractable text.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.chars.is_empty()
    }

    /// Approximate heap bytes, for the cache budget.
    pub(crate) fn cost(&self) -> usize {
        self.chars.len() * std::mem::size_of::<TextChar>()
            + self.lines.len() * std::mem::size_of::<TextLine>()
    }

    /// The text of `range`, with a newline between lines. Out-of-range ends
    /// are clamped.
    #[must_use]
    pub fn text(&self, range: Range<usize>) -> String {
        let mut out = String::new();
        for line in &self.lines {
            let start = line.range.start.max(range.start);
            let end = line.range.end.min(range.end);
            if start >= end {
                continue;
            }
            if !out.is_empty() {
                out.push('\n');
            }
            out.extend(self.chars[start..end].iter().map(|c| c.ch));
        }
        out
    }
}

impl PdfDocument {
    /// The text of a zero-based page, extracting it on the calling thread
    /// when it is not cached. Callers should run this on a background
    /// executor.
    ///
    /// # Errors
    ///
    /// Returns [`PdfError::PageOutOfBounds`] for a missing page.
    pub fn page_text(&self, index: usize) -> Result<Arc<PageText>, PdfError> {
        if let Some(text) = self.cached_page_text(index) {
            return Ok(text);
        }
        let page = self
            .pdf
            .pages()
            .get(index)
            .ok_or(PdfError::PageOutOfBounds(index))?;
        let text = Arc::new(layout::build(extract::collect_glyphs(page)));
        self.text_cache.lock().insert(index, Arc::clone(&text));
        Ok(text)
    }

    /// The text of a page if it was already extracted; never blocks on
    /// extraction.
    #[must_use]
    pub fn cached_page_text(&self, index: usize) -> Option<Arc<PageText>> {
        self.text_cache.lock().get(index)
    }
}
