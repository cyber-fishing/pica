//! Code blocks: removing exactly the indentation the reference
//! implementation removes.
//!
//! The block parser keeps every byte of a code line, including the
//! whitespace that belongs to the indentation, so the renderer works in
//! columns: it knows the column at which the enclosing container's content
//! starts (derived from the container's first line, where tabs may be
//! consumed only in part) and strips up to that column plus the block's own
//! indentation (CommonMark §2.2, §4.4, §4.5).

use pica_buffer::{BufferOffset, TextSource};

use super::Renderer;
use super::escape::normalize_newlines;
use crate::cst::{child_of_kind, collect_text, text_without_prefixes, token_text};
use crate::inline::unescape;
use crate::red::{RedElement, RedNode};
use crate::syntax_kind::{SyntaxKind, TokenKind};

/// The column width of a tab stop.
const TAB_STOP: usize = 4;
/// The indentation that makes a line indented code.
const CODE_INDENT: usize = 4;
/// The indentation that continues a footnote definition.
const FOOTNOTE_INDENT: usize = 4;
/// Columns of whitespace after a list marker beyond which the content is
/// indented code.
const MAX_MARKER_PADDING: usize = 5;

/// The initial number of bytes `line_column` looks back for a line ending.
const LINE_WINDOW: usize = 128;

/// One line of a code block's text, without its container prefix.
struct CodeLine {
    /// The column at which `text` starts.
    column: usize,
    /// The text including its line ending, normalised to `\n`.
    text: String,
}

/// Returns the column after `text` when it starts at column `start`.
fn advance_column(text: &str, start: usize) -> usize {
    text.chars().fold(start, |column, c| {
        column
            + if c == '\t' {
                TAB_STOP - column % TAB_STOP
            } else {
                1
            }
    })
}

/// Removes leading spaces and tabs from `line` until column `target`. A tab
/// that straddles the target leaves the remaining columns as spaces, like the
/// reference implementation.
fn strip_to_column(line: &CodeLine, target: usize) -> String {
    let mut column = line.column;
    for (index, c) in line.text.char_indices() {
        let rest = line.text.get(index..).unwrap_or_default();
        if column >= target || !matches!(c, ' ' | '\t') {
            return rest.to_owned();
        }
        if c == '\t' {
            let width = TAB_STOP - column % TAB_STOP;
            if column + width > target {
                let tail = rest.get(1..).unwrap_or_default();
                return format!("{}{tail}", " ".repeat(column + width - target));
            }
            column += width;
        } else {
            column += 1;
        }
    }
    String::new()
}

/// Returns `true` for the block kinds that have a content column.
fn is_container(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::BlockQuote
            | SyntaxKind::Callout
            | SyntaxKind::ListItem
            | SyntaxKind::FootnoteDefinition
    )
}

impl<S: TextSource + ?Sized> Renderer<'_, S> {
    /// The column at which byte `offset` starts, counted from its line start.
    /// Every block starts at the start of a line, so the search for the line
    /// start never needs to go past the start of the enclosing top-level
    /// block. It looks at a window before `offset` that doubles until it
    /// contains a line ending, so the cost is proportional to the length of
    /// the line, not of the block, and nothing before the line is copied.
    fn line_column(&self, offset: BufferOffset) -> usize {
        let Some(block) = self.tree.top_level_block_at(offset) else {
            return 0;
        };
        let floor = block.range().start.get();
        let mut window = LINE_WINDOW;
        loop {
            let mut from = offset.get().saturating_sub(window).max(floor);
            // A window start inside a character reads as empty; move past it.
            while from < offset.get() && self.source.chunk_at(BufferOffset::new(from)).is_empty() {
                from += 1;
            }
            let text = self.source.slice(BufferOffset::new(from)..offset);
            if let Some(newline) = text.rfind(['\n', '\r']) {
                return advance_column(text.get(newline + 1..).unwrap_or_default(), 0);
            }
            if from <= floor {
                return advance_column(&text, 0);
            }
            window *= 2;
        }
    }

    /// Returns the spaces and tabs that start at `offset` and whether only
    /// line end (or the end of the text) follows them.
    fn blanks_after(&self, offset: BufferOffset) -> (String, bool) {
        let mut run = String::new();
        let mut position = offset;
        loop {
            let chunk = self.source.chunk_at(position);
            if chunk.is_empty() {
                return (run, true);
            }
            for c in chunk.chars() {
                match c {
                    ' ' | '\t' => run.push(c),
                    other => return (run, other == '\n' || other == '\r'),
                }
            }
            position += chunk.len();
        }
    }

    /// The column at which the content of a block quote starts: after the
    /// `>`, its optional space, and one column of a tab that follows it.
    fn quote_column(&self, quote: &RedNode) -> usize {
        let Some(marker) = child_of_kind(quote, SyntaxKind::QuoteMarker) else {
            return 0;
        };
        let end = marker.range().end;
        let column = self.line_column(end);
        let only_bracket = text_without_prefixes(self.source, &marker) == ">";
        let tab_follows = self.source.chunk_at(end).starts_with('\t');
        column + usize::from(only_bracket && tab_follows)
    }

    /// The column at which the content of a list item starts: the marker plus
    /// one to four columns of padding (CommonMark §5.2).
    fn item_column(&self, item: &RedNode) -> usize {
        let Some(marker) = child_of_kind(item, SyntaxKind::ListMarker) else {
            return 0;
        };
        let range = marker.range();
        let after_marker = self.line_column(range.end);
        let (blanks, blank_item) = self.blanks_after(range.end);
        let padding = advance_column(&blanks, after_marker) - after_marker;
        let padding = if blank_item || !(1..MAX_MARKER_PADDING).contains(&padding) {
            1
        } else {
            padding
        };
        after_marker + padding
    }

    /// The column at which the content of `container` starts.
    fn content_column(&self, container: &RedNode) -> usize {
        let mut extra = 0;
        let mut node = container.clone();
        loop {
            match node.kind() {
                SyntaxKind::BlockQuote | SyntaxKind::Callout => {
                    return extra + self.quote_column(&node);
                }
                SyntaxKind::ListItem => return extra + self.item_column(&node),
                SyntaxKind::FootnoteDefinition => {
                    extra += FOOTNOTE_INDENT;
                    let parent = node.ancestors().skip(1).find(|n| is_container(n.kind()));
                    match parent {
                        Some(parent) => node = parent,
                        None => return extra,
                    }
                }
                _ => return extra,
            }
        }
    }

    /// The column at which the content of the container around `block`
    /// starts.
    fn leaf_column(&self, block: &RedNode) -> usize {
        block
            .ancestors()
            .skip(1)
            .find(|node| is_container(node.kind()))
            .map_or(0, |container| self.content_column(&container))
    }

    /// Splits the text of a code node into lines without container prefixes.
    /// `first_column` is the column at which the node starts.
    fn code_lines(&self, node: &RedNode, first_column: usize) -> Vec<CodeLine> {
        let mut lines = Vec::new();
        let mut column = first_column;
        let mut start_column = None;
        let mut text = String::new();
        let mut stack = vec![node.children().collect::<Vec<_>>().into_iter()];
        while let Some(level) = stack.last_mut() {
            match level.next() {
                None => {
                    stack.pop();
                }
                Some(RedElement::Node(child)) if child.kind() == SyntaxKind::ContainerPrefix => {
                    column = advance_column(&collect_text(self.source, &child, |_| false), column);
                }
                Some(RedElement::Node(child)) => {
                    stack.push(child.children().collect::<Vec<_>>().into_iter());
                }
                Some(RedElement::Token(token)) => {
                    let piece = token_text(self.source, &token);
                    start_column.get_or_insert(column);
                    text.push_str(&piece);
                    if token.kind() == TokenKind::LineEnding {
                        lines.push(CodeLine {
                            column: start_column.take().unwrap_or(column),
                            text: normalize_newlines(&std::mem::take(&mut text)),
                        });
                        column = 0;
                    } else {
                        column = advance_column(&piece, column);
                    }
                }
            }
        }
        if !text.is_empty() {
            lines.push(CodeLine {
                column: start_column.unwrap_or(column),
                text: normalize_newlines(&text),
            });
        }
        lines
    }

    /// Renders an indented code block.
    pub(super) fn indented_code(&mut self, node: &RedNode) {
        let first = self.line_column(node.range().start);
        let target = self.leaf_column(node) + CODE_INDENT;
        let literal: String = self
            .code_lines(node, first)
            .iter()
            .map(|line| strip_to_column(line, target))
            .collect();
        self.code_block(None, &literal);
    }

    /// Renders a fenced code block: every body line loses the indentation of
    /// the opening fence.
    pub(super) fn fenced_code(&mut self, node: &RedNode) {
        let info = child_of_kind(node, SyntaxKind::InfoString)
            .map(|info| unescape(text_without_prefixes(self.source, &info).trim()))
            .unwrap_or_default();
        let language = info.split(char::is_whitespace).next().unwrap_or_default();
        let fence_column = child_of_kind(node, SyntaxKind::OpenFence)
            .map_or(0, |fence| self.line_column(fence.range().start));
        let literal: String = child_of_kind(node, SyntaxKind::CodeBody)
            .map(|body| {
                let first = self.line_column(body.range().start);
                self.code_lines(&body, first)
                    .iter()
                    .map(|line| strip_to_column(line, fence_column))
                    .collect()
            })
            .unwrap_or_default();
        self.code_block((!language.is_empty()).then_some(language), &literal);
    }
}
