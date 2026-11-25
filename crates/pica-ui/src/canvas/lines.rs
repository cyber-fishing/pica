//! Splitting shaped text into the lines handed to the shaper.

use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;

use crate::canvas::textmap::ShapedIndex;

/// The longest line handed to the shaper, in bytes; longer ones are chunked.
pub const MAX_SHAPED_LINE: usize = 4096;

/// Splits `text` at `\n` (the newline itself is in no line) and chunks lines
/// longer than `max` bytes, preferring a break after whitespace in the second
/// half of a chunk and never splitting a grapheme cluster. A cluster longer
/// than `max` is a chunk of its own rather than a split cluster.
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
///
/// Every cut is an extended grapheme cluster boundary (UAX #29). Whitespace
/// in the second half of the window is preferred, but only where a cluster
/// ends there — a space may be followed by a combining mark that belongs to
/// the same cluster. A single cluster longer than `max` becomes a chunk of
/// its own: exceeding the byte budget is safe, splitting the cluster is not.
fn chunk_end(rest: &str, max: usize) -> usize {
    // The first cluster may extend past the window, or be the whole `rest`.
    let first = rest.graphemes(true).next().map_or(1, str::len);
    if first >= max {
        // A cluster longer than the budget is a chunk of its own.
        return first;
    }
    let mut cut = max.min(rest.len());
    while !rest.is_char_boundary(cut) {
        cut -= 1;
    }
    let window = rest.get(..cut).unwrap_or_default();
    let mut preferred = None;
    let mut fallback = first;
    for (at, _) in window.grapheme_indices(true) {
        if at == 0 {
            continue;
        }
        fallback = at;
        if at > cut / 2
            && rest
                .get(..at)
                .and_then(|before| before.graphemes(true).next_back())
                .is_some_and(|previous| previous.chars().last().is_some_and(char::is_whitespace))
        {
            preferred = Some(at);
        }
    }
    preferred.unwrap_or(fallback)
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

    /// Every cut is a UAX #29 boundary and the chunks join back to `text`.
    fn assert_chunked(text: &str, max: usize) {
        let rope = pica_buffer::Rope::from(text);
        let lines = split_lines(text, max);
        assert!(lines.len() > 1, "the line is long enough to chunk");
        let mut covered = 0;
        for line in &lines {
            assert_eq!(line.start.get(), covered, "chunks are contiguous");
            covered = line.end.get();
            for at in [line.start.get(), line.end.get()] {
                let boundary = pica_buffer::BufferOffset::new(at);
                assert!(
                    at == 0 || at == text.len() || rope.is_grapheme_boundary(boundary),
                    "cut at {at} splits a cluster (max {max})"
                );
            }
        }
        assert_eq!(covered, text.len(), "nothing is lost");
        let joined: String = lines
            .iter()
            .map(|line| &text[line.start.get()..line.end.get()])
            .collect();
        assert_eq!(joined, text);
    }

    /// Whitespace followed by a combining mark is one cluster: the fast
    /// path must not cut between the space and the mark (#60).
    #[test]
    fn whitespace_followed_by_a_combining_mark_is_not_split() {
        let text = format!("{} \u{0301}{}", "a".repeat(50), "b".repeat(80));
        assert_chunked(&text, 64);
        // Several positions of the space-plus-mark pair around the window.
        for before in [30, 48, 62, 63, 64, 65, 70] {
            let text = format!("{} \u{0301}{}", "a".repeat(before), "b".repeat(90));
            assert_chunked(&text, 64);
        }
    }

    /// A cluster longer than the whole window is a chunk of its own (#60).
    #[test]
    fn an_overlong_cluster_is_not_split_to_fit_the_budget() {
        let text = format!("e{}{}", "\u{0301}".repeat(3000), "tail");
        let lines = split_lines(&text, MAX_SHAPED_LINE);
        assert_eq!(lines[0].end.get() - lines[0].start.get(), 1 + 3000 * 2);
        assert_chunked(&text, MAX_SHAPED_LINE);
        assert_chunked(&text, 64);
    }

    #[test]
    fn mixed_crlf_cjk_emoji_and_combining_marks_chunk_safely() {
        let family = "👨\u{200d}👩\u{200d}👧";
        let text = format!(
            "{} \u{0301}{}\r\n{}{}\r\n",
            "你".repeat(40),
            "好".repeat(60),
            family.repeat(20),
            "e\u{0301}".repeat(80),
        );
        let rope = pica_buffer::Rope::from(text.as_str());
        for max in [32, 64, 4096] {
            let lines = split_lines(&text, max);
            assert!(lines.len() > 1);
            for line in &lines {
                for at in [line.start.get(), line.end.get()] {
                    let boundary = pica_buffer::BufferOffset::new(at);
                    // A `\r` left at a line's end is stripped by the shaper
                    // input, not by a chunk boundary; what must never split
                    // is a cluster the chunks divide.
                    if text[..at].ends_with('\r') {
                        continue;
                    }
                    assert!(
                        at == 0 || at == text.len() || rope.is_grapheme_boundary(boundary),
                        "cut at {at} splits a cluster (max {max})"
                    );
                }
                // The text a chunk covers is contiguous source.
                let _ = &text[line.start.get()..line.end.get()];
            }
            // Each source line is reassembled by its own chunks.
            let mut rebuilt = String::new();
            let mut last_end = 0;
            for line in &lines {
                assert!(line.start.get() >= last_end, "chunks are ordered");
                let gap = &text[last_end..line.start.get()];
                assert!(
                    gap.chars().all(|c| c == '\n' || c == '\r'),
                    "only line endings sit between chunks: {gap:?}"
                );
                rebuilt.push_str(gap);
                rebuilt.push_str(&text[line.start.get()..line.end.get()]);
                last_end = line.end.get();
            }
            rebuilt.push_str(&text[last_end..]);
            assert_eq!(rebuilt, text, "the document is preserved (max {max})");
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
