//! A text selection that may span pages, stored in page coordinates (page
//! index and character caret) so it survives zoom and relayout.

use std::ops::Range;

use crate::{PdfDocument, PdfError};

/// A caret in the document: between characters of one page.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct TextPosition {
    /// Zero-based page.
    pub page: usize,
    /// Caret index into that page's characters.
    pub caret: usize,
}

/// The characters between an anchor and a head.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextSelection {
    /// Where the selection started.
    pub anchor: TextPosition,
    /// Where it currently ends; may precede the anchor.
    pub head: TextPosition,
}

impl TextSelection {
    /// The selection's ends in document order.
    #[must_use]
    pub fn ordered(&self) -> (TextPosition, TextPosition) {
        (self.anchor.min(self.head), self.anchor.max(self.head))
    }

    /// Whether anchor and head coincide.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }

    /// The part of `page` (which has `len` characters) that is selected.
    #[must_use]
    pub fn on_page(&self, page: usize, len: usize) -> Option<Range<usize>> {
        let (start, end) = self.ordered();
        if page < start.page || page > end.page {
            return None;
        }
        let from = if page == start.page { start.caret } else { 0 };
        let to = if page == end.page { end.caret } else { len };
        let range = from.min(len)..to.min(len);
        (range.start < range.end).then_some(range)
    }
}

impl PdfDocument {
    /// The selected text, pages joined with a newline. Extracts uncached
    /// pages on the calling thread, so callers should use a background
    /// executor.
    ///
    /// # Errors
    ///
    /// Returns [`PdfError::PageOutOfBounds`] when the selection names a
    /// page the document does not have.
    pub fn selection_text(&self, selection: &TextSelection) -> Result<String, PdfError> {
        let (start, end) = selection.ordered();
        let mut parts = Vec::new();
        for page in start.page..=end.page {
            let text = self.page_text(page)?;
            if let Some(range) = selection.on_page(page, text.len()) {
                parts.push(text.text(range));
            }
        }
        Ok(parts.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(page: usize, caret: usize) -> TextPosition {
        TextPosition { page, caret }
    }

    #[test]
    fn selections_order_and_slice_per_page() {
        let backwards = TextSelection {
            anchor: at(2, 4),
            head: at(0, 3),
        };
        assert_eq!(backwards.ordered(), (at(0, 3), at(2, 4)));
        assert_eq!(backwards.on_page(0, 10), Some(3..10));
        assert_eq!(backwards.on_page(1, 10), Some(0..10));
        assert_eq!(backwards.on_page(2, 10), Some(0..4));
        assert_eq!(backwards.on_page(3, 10), None);
        assert_eq!(backwards.on_page(2, 2), Some(0..2));
        let caret = TextSelection {
            anchor: at(1, 5),
            head: at(1, 5),
        };
        assert!(caret.is_empty());
        assert_eq!(caret.on_page(1, 10), None);
    }
}
