//! Case-insensitive substring search within one page's lines.

use std::ops::Range;

use super::PageText;
use super::layout::normalise;

/// Every non-overlapping match of `query` in `page`, as character ranges in
/// reading order. Matching ignores case and treats any white space in the
/// query as a single space; a match never spans a line break.
#[must_use]
pub fn find_all(page: &PageText, query: &str) -> Vec<Range<usize>> {
    let needle = fold_query(query);
    if needle.is_empty() {
        return Vec::new();
    }
    let mut found = Vec::new();
    for line in page.lines() {
        let hay: Vec<char> = page.chars()[line.range.clone()]
            .iter()
            .map(|c| fold(c.ch))
            .collect();
        let mut at = 0;
        while at + needle.len() <= hay.len() {
            if hay[at..at + needle.len()] == needle[..] {
                found.push(line.range.start + at..line.range.start + at + needle.len());
                at += needle.len();
            } else {
                at += 1;
            }
        }
    }
    found
}

fn fold(ch: char) -> char {
    ch.to_lowercase().next().unwrap_or(ch)
}

fn fold_query(query: &str) -> Vec<char> {
    let mut out: Vec<char> = Vec::new();
    for ch in normalise(query) {
        if ch == ' ' && out.last().is_none_or(|&last| last == ' ') {
            continue;
        }
        out.push(fold(ch));
    }
    if out.last() == Some(&' ') {
        out.pop();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::extract::RawGlyph;
    use super::super::geometry::{Frame, TextRect};
    use super::super::layout;
    use super::*;

    fn once(range: Range<usize>) -> Vec<Range<usize>> {
        std::iter::once(range).collect()
    }

    fn page(lines: &[&str]) -> PageText {
        let mut glyphs = Vec::new();
        for (row, line) in lines.iter().enumerate() {
            for (column, ch) in line.chars().enumerate() {
                glyphs.push(RawGlyph {
                    text: ch.to_string(),
                    rect: TextRect {
                        x0: column as f32 * 10.0,
                        y0: row as f32 * 20.0,
                        x1: column as f32 * 10.0 + 10.0,
                        y1: row as f32 * 20.0 + 10.0,
                    },
                    frame: Frame::Right,
                    em: 10.0,
                });
            }
        }
        layout::build(glyphs)
    }

    #[test]
    fn matches_ignore_case_and_do_not_overlap() {
        let page = page(&["Hello hello HELLO", "aaaa"]);
        assert_eq!(find_all(&page, "hello"), [0..5, 6..11, 12..17]);
        assert_eq!(find_all(&page, "AA"), [17..19, 19..21]);
    }

    #[test]
    fn cjk_emoji_and_multi_word_queries_match() {
        let page = page(&["你好，世界 🙂 ok", "next"]);
        assert_eq!(find_all(&page, "世界"), once(3..5));
        assert_eq!(find_all(&page, "🙂"), once(6..7));
        assert_eq!(find_all(&page, "  界   🙂 "), once(4..7));
    }

    #[test]
    fn no_match_spans_lines_and_empty_queries_match_nothing() {
        let page = page(&["ab", "cd"]);
        assert!(find_all(&page, "bc").is_empty());
        assert!(find_all(&page, "").is_empty());
        assert!(find_all(&page, "   ").is_empty());
    }

    #[test]
    fn ligature_queries_match_expanded_text() {
        let page = page(&["office"]);
        assert_eq!(find_all(&page, "o\u{FB03}ce"), once(0..6));
    }
}
