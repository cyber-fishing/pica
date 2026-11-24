//! Splitting shaped text into the lines handed to the shaper.

use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;

use crate::canvas::textmap::ShapedIndex;

/// The longest line handed to the shaper, in bytes; longer ones are chunked.
pub const MAX_SHAPED_LINE: usize = 4096;

/// Splits `text` at `\n` (the newline itself is in no line) and chunks lines
/// longer than `max` bytes, preferring a break after whitespace in the second
/// half of a chunk and never splitting a grapheme cluster.
#[must_use]
pub fn split_lines(text: &str, max: usize) -> Vec<Range<ShapedIndex>> {
    let max = max.max(4);
    let mut lines = Vec::new();
    let mut start = 0;
    for line in text.split('\n') {
        let end = start + line.len();
        let mut chunk_start = start;
        while end - chunk_start > max {
            let cut = chunk_end(text.get(chunk_start..end).unwrap_or_default(), max);
            lines.push(ShapedIndex::new(chunk_start)..ShapedIndex::new(chunk_start + cut));
            chunk_start += cut;
        }
        lines.push(ShapedIndex::new(chunk_start)..ShapedIndex::new(end));
        start = end + 1;
    }
    lines
}

/// The length of the first chunk of `rest`, which is longer than `max`.
fn chunk_end(rest: &str, max: usize) -> usize {
    let mut cut = max.min(rest.len());
    while !rest.is_char_boundary(cut) {
        cut -= 1;
    }
    let window = rest.get(..cut).unwrap_or_default();
    if let Some((at, space)) = window.char_indices().rfind(|(_, c)| c.is_whitespace())
        && at + space.len_utf8() > cut / 2
    {
        return at + space.len_utf8();
    }
    // The last cluster of the window may continue past it; start the next
    // chunk with it.
    match window.grapheme_indices(true).next_back() {
        Some((at, _)) if at > 0 => at,
        _ => cut.max(1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_lines_handles_empty_and_trailing_lines() {
        let lines = |t: &str| -> Vec<(usize, usize)> {
            split_lines(t, 100)
                .into_iter()
                .map(|r| (r.start.get(), r.end.get()))
                .collect()
        };
        assert_eq!(lines(""), vec![(0, 0)]);
        assert_eq!(lines("a\n\nb"), vec![(0, 1), (2, 2), (3, 4)]);
        assert_eq!(lines("a\n"), vec![(0, 1), (2, 2)]);
    }

    #[test]
    fn long_lines_are_chunked_at_whitespace_when_possible() {
        let text = "word ".repeat(40);
        let lines = split_lines(&text, 64);
        assert!(lines.len() > 1);
        for line in &lines {
            assert!(line.end.get() - line.start.get() <= 64);
        }
        for pair in lines.windows(2) {
            assert!(
                text[..pair[0].end.get()].ends_with(' '),
                "breaks after a space"
            );
            assert_eq!(pair[0].end, pair[1].start, "chunks are contiguous");
        }
        assert_eq!(lines.last().map(|l| l.end.get()), Some(text.len()));
    }

    #[test]
    fn long_lines_without_spaces_never_split_graphemes() {
        let family = "👨\u{200d}👩\u{200d}👧";
        let text = family.repeat(30);
        for max in [20, 64] {
            let lines = split_lines(&text, max);
            let mut covered = 0;
            for line in &lines {
                assert_eq!(line.start.get(), covered);
                covered = line.end.get();
                assert!(
                    text.is_char_boundary(line.start.get())
                        && text.is_char_boundary(line.end.get())
                );
                assert_eq!(
                    line.start.get() % family.len(),
                    0,
                    "starts on a family: {line:?}"
                );
            }
            assert_eq!(covered, text.len());
        }
    }

    #[test]
    fn cjk_lines_chunk_on_char_boundaries() {
        let text = "你".repeat(5000);
        let lines = split_lines(&text, MAX_SHAPED_LINE);
        assert!(lines.len() >= 4);
        assert!(lines.iter().all(|l| text.is_char_boundary(l.end.get())));
    }
}
