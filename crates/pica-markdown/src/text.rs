//! Line access over a [`TextSource`] and the per-line column cursor.
//!
//! The block parser reads the document one line at a time; a line is
//! borrowed from the source when it lies inside one storage chunk and is
//! never materialised together with the rest of the document.

use std::borrow::Cow;
use std::ops::Range;

use pica_buffer::{BufferOffset, TextSource};

/// Width of a tab stop in columns (CommonMark §2.2).
const TAB_STOP: usize = 4;

/// Returns the end of the line content and the end of its line ending for
/// the line starting at `start`.
pub(crate) fn line_bounds<S: TextSource + ?Sized>(source: &S, start: usize) -> (usize, usize) {
    let mut position = start;
    loop {
        let chunk = source.chunk_at(BufferOffset::new(position));
        if chunk.is_empty() {
            return (position, position);
        }
        let bytes = chunk.as_bytes();
        match bytes.iter().position(|&b| b == b'\n' || b == b'\r') {
            Some(index) => {
                let at = position + index;
                if bytes.get(index) == Some(&b'\n') {
                    return (at, at + 1);
                }
                let next = match bytes.get(index + 1) {
                    Some(&byte) => Some(byte),
                    None => source
                        .chunk_at(BufferOffset::new(at + 1))
                        .as_bytes()
                        .first()
                        .copied(),
                };
                let end = if next == Some(b'\n') { at + 2 } else { at + 1 };
                return (at, end);
            }
            None => position += chunk.len(),
        }
    }
}

/// Reads `range` of the source.
pub(crate) fn slice<S: TextSource + ?Sized>(source: &S, range: Range<usize>) -> Cow<'_, str> {
    source.slice(BufferOffset::new(range.start)..BufferOffset::new(range.end))
}

/// Returns `text[start..end]`, or an empty string when the bounds are not
/// character boundaries.
///
/// Every caller computes its bounds from ASCII delimiters or from character
/// iteration, so the fallback is unreachable; it exists so that a logic error
/// can never turn into a panic on user text.
pub(crate) fn sub(text: &str, start: usize, end: usize) -> &str {
    let piece = text.get(start..end);
    debug_assert!(piece.is_some(), "bad slice {start}..{end}");
    piece.unwrap_or_default()
}

/// Returns `true` for a space or a tab.
pub(crate) fn is_space_or_tab(byte: Option<u8>) -> bool {
    matches!(byte, Some(b' ' | b'\t'))
}

/// Returns `true` when `text` contains only spaces and tabs.
pub(crate) fn is_blank(text: &str) -> bool {
    text.bytes().all(|b| b == b' ' || b == b'\t')
}

/// The position of the parser inside one line, in bytes and in virtual
/// columns, following the CommonMark reference implementation.
#[derive(Debug)]
pub(crate) struct Cursor<'a> {
    /// The line content without its line ending.
    pub text: &'a str,
    /// The line ending (possibly empty at the end of the document).
    pub eol: &'a str,
    /// The absolute offset of the first byte of the line.
    pub line_start: usize,
    /// The current byte offset inside `text`.
    pub offset: usize,
    /// The current virtual column.
    pub column: usize,
    /// The byte offset of the next non-space character.
    pub next_nonspace: usize,
    /// The column of the next non-space character.
    pub next_nonspace_column: usize,
    /// Columns of indentation between `column` and `next_nonspace_column`.
    pub indent: usize,
    /// `true` when `indent` reaches the indented-code threshold.
    pub indented: bool,
    /// `true` when the rest of the line holds only spaces and tabs.
    pub blank: bool,
}

impl<'a> Cursor<'a> {
    /// Creates a cursor at the start of a line.
    pub fn new(text: &'a str, eol: &'a str, line_start: usize) -> Self {
        let mut cursor = Self {
            text,
            eol,
            line_start,
            offset: 0,
            column: 0,
            next_nonspace: 0,
            next_nonspace_column: 0,
            indent: 0,
            indented: false,
            blank: false,
        };
        cursor.find_next_nonspace();
        cursor
    }

    /// Returns the byte at `index`, if any.
    pub fn byte(&self, index: usize) -> Option<u8> {
        self.text.as_bytes().get(index).copied()
    }

    /// Returns the rest of the line from `index`.
    pub fn rest_from(&self, index: usize) -> &'a str {
        self.text.get(index..).unwrap_or_default()
    }

    /// Locates the next non-space character and updates the indentation.
    pub fn find_next_nonspace(&mut self) {
        let mut index = self.offset;
        let mut columns = self.column;
        loop {
            match self.byte(index) {
                Some(b' ') => {
                    index += 1;
                    columns += 1;
                }
                Some(b'\t') => {
                    index += 1;
                    columns += TAB_STOP - (columns % TAB_STOP);
                }
                _ => break,
            }
        }
        self.blank = index >= self.text.len();
        self.next_nonspace = index;
        self.next_nonspace_column = columns;
        self.indent = columns - self.column;
        self.indented = self.indent >= TAB_STOP;
    }

    /// Moves to the next non-space character.
    pub fn advance_next_nonspace(&mut self) {
        self.offset = self.next_nonspace;
        self.column = self.next_nonspace_column;
    }

    /// Advances by `count` characters, or by `count` columns when `columns`
    /// is set (in which case a tab may be consumed only partly).
    pub fn advance_offset(&mut self, mut count: usize, columns: bool) {
        while count > 0 {
            let Some(c) = self.rest_from(self.offset).chars().next() else {
                break;
            };
            if c == '\t' {
                let to_tab = TAB_STOP - (self.column % TAB_STOP);
                if columns {
                    // A tab wider than the remaining count is only partly
                    // consumed: the column moves but the byte stays.
                    let advance = to_tab.min(count);
                    self.column += advance;
                    if to_tab <= count {
                        self.offset += 1;
                    }
                    count -= advance;
                } else {
                    self.column += to_tab;
                    self.offset += 1;
                    count -= 1;
                }
            } else {
                self.offset += c.len_utf8();
                self.column += 1;
                count -= 1;
            }
        }
    }

    /// Advances character by character to the byte offset `target`,
    /// expanding tabs fully.
    pub fn advance_to(&mut self, target: usize) {
        while self.offset < target {
            let Some(c) = self.rest_from(self.offset).chars().next() else {
                break;
            };
            if c == '\t' {
                self.column += TAB_STOP - (self.column % TAB_STOP);
            } else {
                self.column += 1;
            }
            self.offset += c.len_utf8();
        }
    }

    /// Advances to the end of the line content.
    pub fn advance_to_end(&mut self) {
        self.offset = self.text.len();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_bounds_handle_every_line_ending() {
        let text = "a\r\nb\rc\nd";
        assert_eq!(line_bounds(text, 0), (1, 3));
        assert_eq!(line_bounds(text, 3), (4, 5));
        assert_eq!(line_bounds(text, 5), (6, 7));
        assert_eq!(line_bounds(text, 7), (8, 8));
        assert_eq!(line_bounds(text, 8), (8, 8));
        assert_eq!(line_bounds("x\r", 0), (1, 2));
    }

    #[test]
    fn tabs_expand_to_the_next_stop() {
        let mut cursor = Cursor::new(" \tfoo", "", 0);
        assert_eq!((cursor.next_nonspace, cursor.indent), (2, 4));
        assert!(cursor.indented);
        cursor.advance_offset(2, true);
        assert_eq!((cursor.offset, cursor.column), (1, 2));
        cursor.find_next_nonspace();
        assert_eq!(cursor.indent, 2);
    }
}
