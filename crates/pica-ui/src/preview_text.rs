//! Bounded, lossless text fragments for virtualized read-only previews.
use pica_buffer::{Bias, BufferOffset, Rope, TextSource as _};
use std::ops::Range;

const ROW_BYTES: usize = 1536;
const ROW_LINES: usize = 16;

/// Prefer whole lines and keep the original byte ranges even for mixed CRLF,
/// CJK and a single long unbroken line. Empty slices denote absent diff sides.
fn row_bytes(text: &str, last: bool) -> usize {
    let end = text.len();
    let mut splits = text.match_indices('\n').map(|(i, _)| i + 1).take(ROW_LINES);
    let mut take = splits.by_ref().nth(ROW_LINES - 1).unwrap_or_else(|| {
        if last {
            end
        } else {
            text.rfind('\n').map_or(end, |i| i + 1)
        }
    });
    if (!last || take < text.len()) && !text[..take].ends_with('\n') {
        // Keep common combining runs and emoji sequences on one row.
        use unicode_segmentation::UnicodeSegmentation as _;
        if let Some((at, _)) = text[..take].grapheme_indices(true).next_back()
            && at > 0
        {
            take = at;
        }
    }
    take
}

pub(crate) fn chunks(mut text: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut offset = 0;
    while !text.is_empty() {
        let end = text.floor_char_boundary(ROW_BYTES.min(text.len()));
        let take = row_bytes(&text[..end], end == text.len());
        out.push(offset..offset + take);
        offset += take;
        text = &text[take..];
    }
    out
}

/// Absolute byte offsets into a live document. No row owns the source text.
pub(crate) fn rope_chunks(rope: &Rope, range: Range<BufferOffset>) -> Vec<Range<usize>> {
    if rope.check_range(&range).is_err() {
        return Vec::new();
    }
    let mut start = range.start;
    let mut out = Vec::new();
    let reader = rope.reader();
    while start < range.end {
        let end = rope.clip_offset(
            start + ROW_BYTES.min(range.end.bytes_since(start)),
            Bias::Left,
        );
        let text = reader.slice(start..end);
        let take = row_bytes(&text, end == range.end);
        out.push(start.get()..start.get() + take);
        start += take;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn snapshot_fragments_are_lossless_and_bounded_for_long_lines_emoji_and_crlf() {
        for s in [
            "🌊x👩‍💻e\u{301}".repeat(2400),
            "\n".repeat(50_000),
            "第一行\r\n第二行\r\n".repeat(3000),
            "a".repeat(ROW_BYTES - 1) + "\r\n界",
        ] {
            let spans = chunks(&s);
            let rope = Rope::from(format!("🙂{s}是"));
            let offset = BufferOffset::new("🙂".len());
            let parts = rope_chunks(&rope, offset..offset + s.len());
            assert_eq!(
                spans,
                parts
                    .into_iter()
                    .map(|r| r.start - offset.get()..r.end - offset.get())
                    .collect::<Vec<_>>()
            );
            assert!(
                spans.iter().all(|r| r.len() <= ROW_BYTES
                    && !r.is_empty()
                    && !s[r.clone()].ends_with('\r'))
            );
            assert_eq!(spans.iter().map(|r| &s[r.clone()]).collect::<String>(), s);
        }
    }
}
