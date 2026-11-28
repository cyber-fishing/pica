//! Blank lines: no trailing whitespace on them, and at most one between
//! blocks.

use std::ops::Range;

use pica_buffer::BufferOffset;
use pica_markdown::{RedNode, RedToken, TokenKind};

use super::sink::Sink;

/// Plans the edits of one `BlankLines` node. `live` spans the document's
/// content: blank lines before it or after it are left in number, so a
/// file's leading and trailing blank lines are not guessed at.
pub(super) fn plan(sink: &mut Sink<'_>, node: &RedNode, live: &Range<BufferOffset>) {
    let range = node.range();
    let lines = lines(node);
    let between = range.start > live.start && range.end < live.end;
    let kept = if between { 1 } else { lines.len() };
    for line in lines.iter().take(kept) {
        if let Some(whitespace) = line.trailing_whitespace() {
            sink.trim_end(whitespace);
        }
    }
    if between && let Some(first) = lines.first() {
        sink.delete(first.end..range.end);
    }
}

/// One line of a blank run: its tokens, the last being the line ending.
struct Line {
    tokens: Vec<RedToken>,
    end: BufferOffset,
}

impl Line {
    /// The whitespace token right before the line ending, which is where
    /// both a whitespace-only line and a container prefix with a trailing
    /// space end.
    fn trailing_whitespace(&self) -> Option<Range<BufferOffset>> {
        let [.., whitespace, _] = self.tokens.as_slice() else {
            return None;
        };
        (whitespace.kind() == TokenKind::Whitespace).then(|| whitespace.range())
    }
}

/// The complete lines of `node`; a final line without a line ending is
/// dropped.
fn lines(node: &RedNode) -> Vec<Line> {
    let mut lines = Vec::new();
    let mut tokens = Vec::new();
    for token in node.descendant_tokens() {
        let ends_line = token.kind() == TokenKind::LineEnding;
        let end = token.range().end;
        tokens.push(token);
        if ends_line {
            lines.push(Line {
                tokens: std::mem::take(&mut tokens),
                end,
            });
        }
    }
    lines
}
