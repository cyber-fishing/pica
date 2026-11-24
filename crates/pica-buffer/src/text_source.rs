//! Read-only access to buffer text that may be stored in non-contiguous chunks.

use std::borrow::Cow;
use std::ops::Range;

use crate::coords::BufferOffset;

/// A read-only view of UTF-8 text addressed by [`BufferOffset`].
///
/// Consumers such as the Markdown parser depend on this trait instead of a
/// concrete buffer type, so they work on a plain `str` in tests and on the rope
/// in the editor without copying the whole document.
pub trait TextSource {
    /// Returns the total length of the text in UTF-8 bytes.
    fn len(&self) -> usize;

    /// Returns `true` when the text is empty.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Returns the contiguous text that starts at `offset` and runs to the end
    /// of the storage chunk containing it.
    ///
    /// The result is empty only when `offset` is at or past the end of the
    /// text. `offset` must lie on a UTF-8 character boundary.
    fn chunk_at(&self, offset: BufferOffset) -> &str;

    /// Returns the offset one past the last byte of the text.
    fn end(&self) -> BufferOffset {
        BufferOffset::new(self.len())
    }

    /// Returns the text in `range`, borrowing when it lies inside one chunk.
    ///
    /// The range is clamped to the end of the text. Both ends must lie on
    /// UTF-8 character boundaries.
    fn slice(&self, range: Range<BufferOffset>) -> Cow<'_, str> {
        let wanted = BufferOffset::range_len(&range);
        let first = self.chunk_at(range.start);
        if let Some(borrowed) = first.get(..wanted) {
            return Cow::Borrowed(borrowed);
        }

        let mut text = String::with_capacity(wanted);
        let mut position = range.start;
        while text.len() < wanted {
            let chunk = self.chunk_at(position);
            if chunk.is_empty() {
                break;
            }
            let remaining = wanted - text.len();
            let piece = chunk.get(..remaining).unwrap_or(chunk);
            text.push_str(piece);
            position += piece.len();
        }
        Cow::Owned(text)
    }
}

impl TextSource for str {
    fn len(&self) -> usize {
        str::len(self)
    }

    fn chunk_at(&self, offset: BufferOffset) -> &str {
        self.get(offset.get()..).unwrap_or_default()
    }
}

impl TextSource for String {
    fn len(&self) -> usize {
        String::len(self)
    }

    fn chunk_at(&self, offset: BufferOffset) -> &str {
        self.as_str().chunk_at(offset)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A source split into fixed chunks, to exercise the multi-chunk path.
    struct Chunked(Vec<&'static str>);

    impl TextSource for Chunked {
        fn len(&self) -> usize {
            self.0.iter().map(|chunk| chunk.len()).sum()
        }

        fn chunk_at(&self, offset: BufferOffset) -> &str {
            let mut start = 0;
            for chunk in &self.0 {
                let end = start + chunk.len();
                if offset.get() < end {
                    return &chunk[offset.get() - start..];
                }
                start = end;
            }
            ""
        }
    }

    fn range(start: usize, end: usize) -> Range<BufferOffset> {
        BufferOffset::new(start)..BufferOffset::new(end)
    }

    #[test]
    fn str_slices_borrow_and_clamp_at_the_end() {
        let text = "a你🙂\r\n";
        assert_eq!(TextSource::len(text), 10);
        assert!(matches!(text.slice(range(1, 4)), Cow::Borrowed("你")));
        assert_eq!(text.slice(range(4, 99)), "🙂\r\n");
        assert_eq!(text.chunk_at(BufferOffset::new(10)), "");
        assert_eq!(text.chunk_at(BufferOffset::new(11)), "");
    }

    #[test]
    fn slices_spanning_chunks_are_stitched_together() {
        let source = Chunked(vec!["# 标", "题\r", "\n🙂 end"]);
        let whole = "# 标题\r\n🙂 end";
        assert_eq!(source.len(), whole.len());
        assert_eq!(source.slice(range(0, whole.len())), whole);
        assert_eq!(source.slice(range(2, 10)), "标题\r\n");
        assert!(matches!(source.slice(range(0, 2)), Cow::Borrowed("# ")));
        assert_eq!(source.end(), BufferOffset::new(whole.len()));
    }
}
