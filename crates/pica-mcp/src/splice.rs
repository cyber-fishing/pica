//! Line-ending and blank-line normalisation for Markdown inserted by the
//! section tools.

use std::ops::Range;

use pica_buffer::{BufferOffset, LineEnding, Rope, TextEdit, TextSource};

/// Builds the edit that replaces `region` (which starts and ends on a line
/// start, or at the end of the document) with `markdown`, normalised:
///
/// - line endings (`\r\n` and `\n`) become `eol`;
/// - blank lines around the text are dropped and exactly one line ending ends
///   it;
/// - a missing line ending before the region (an unterminated last line) is
///   added;
/// - exactly one blank line separates the text from a non-blank line before
///   and after it, added only where missing.
///
/// Blank `markdown` deletes the region's content, leaving a single separating
/// blank line only when both neighbours are non-blank.
pub(crate) fn splice(
    text: &Rope,
    region: Range<BufferOffset>,
    markdown: &str,
    eol: LineEnding,
) -> TextEdit {
    let eol = eol.as_str();
    let body = normalise(markdown, eol);
    let before = Before::at(text, region.start);
    let after_is_text = region.end < text.end() && !line_is_blank_at(text, region.end);
    let mut replacement = String::new();
    if body.is_empty() {
        if after_is_text && !before.separated {
            replacement.push_str(eol);
        }
    } else {
        if before.unterminated {
            replacement.push_str(eol);
        }
        if !before.separated {
            replacement.push_str(eol);
        }
        replacement.push_str(&body);
        replacement.push_str(eol);
        if after_is_text {
            replacement.push_str(eol);
        }
    }
    TextEdit::replace(region, replacement)
}

/// `markdown` with `eol` line endings, without leading or trailing blank lines
/// and without a final line ending.
fn normalise(markdown: &str, eol: &str) -> String {
    let unified = markdown.replace("\r\n", "\n");
    let lines: Vec<&str> = unified.split('\n').collect();
    let first = lines.iter().position(|line| !line.trim().is_empty());
    let last = lines.iter().rposition(|line| !line.trim().is_empty());
    match first.zip(last) {
        Some((first, last)) => lines
            .get(first..=last)
            .map_or_else(String::new, |kept| kept.join(eol)),
        None => String::new(),
    }
}

/// What precedes an insertion point.
struct Before {
    /// The text before the point ends in a line without a line ending.
    unterminated: bool,
    /// The point is at the document start or follows a blank line.
    separated: bool,
}

impl Before {
    fn at(text: &Rope, offset: BufferOffset) -> Self {
        if offset == BufferOffset::ZERO {
            return Self {
                unterminated: false,
                separated: true,
            };
        }
        let point = text.offset_to_point(offset);
        let (unterminated, row) = if point.column == 0 {
            (false, point.row.saturating_sub(1))
        } else {
            (true, point.row)
        };
        let blank = text
            .line_range(row)
            .is_none_or(|line| text.slice(line).trim().is_empty());
        Self {
            unterminated,
            separated: blank,
        }
    }
}

/// Whether the line starting at `offset` is empty or whitespace only.
fn line_is_blank_at(text: &Rope, offset: BufferOffset) -> bool {
    text.line_range(text.offset_to_point(offset).row)
        .is_none_or(|line| text.slice(line).trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(source: &str, at: usize, markdown: &str, eol: LineEnding) -> String {
        let text = Rope::from(source);
        let offset = BufferOffset::new(at);
        let edit = splice(&text, offset..offset, markdown, eol);
        let mut result = text.clone();
        result.apply_edits(&[edit]).unwrap();
        result.to_string()
    }

    #[test]
    fn separates_both_sides_without_duplicating_blank_lines() {
        assert_eq!(
            apply("# A\n# B\n", 4, "x\r\ny\n\n", LineEnding::Lf),
            "# A\n\nx\ny\n\n# B\n"
        );
        assert_eq!(
            apply("# A\n\n# B\n", 5, "x", LineEnding::Lf),
            "# A\n\nx\n\n# B\n"
        );
    }

    #[test]
    fn unterminated_last_line_gets_its_terminator() {
        assert_eq!(apply("# A", 3, "x", LineEnding::Crlf), "# A\r\n\r\nx\r\n");
    }

    #[test]
    fn blank_markdown_normalises_to_nothing() {
        assert_eq!(normalise(" \n\t\r\n", "\n"), "");
        assert_eq!(normalise("\n\n  a\r\n b \n\n", "\r\n"), "  a\r\n b ");
    }
}
