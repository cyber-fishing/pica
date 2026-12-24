//! Walks the block tree and lets each rule propose edits.
//!
//! Only blocks whose whitespace is not content are visited: paragraphs,
//! headings, list items, tables and blank runs, and the containers that hold
//! them. Fenced and indented code, math, HTML, frontmatter and reference
//! definitions are never entered.

use std::collections::BTreeSet;
use std::ops::Range;

use pica_buffer::{BufferOffset, Rope, TextEdit};
use pica_markdown::{RedElement, RedNode, SyntaxKind, SyntaxTree, TokenKind};

use super::FormatOptions;
use super::sink::Sink;
use super::{blank, cjk_spacing, spacing, table};

/// Plans the edits of every top-level block of `tree`, one group per block
/// that changes. Groups are ordered, and their edits are ordered and do not
/// overlap.
pub(super) fn plan_with_options(
    text: &Rope,
    tree: &SyntaxTree,
    options: &FormatOptions,
) -> Vec<Vec<TextEdit>> {
    let all: Vec<usize> = (0..tree.top_level_count()).collect();
    plan_top_level_indices(text, tree, &all, options, true)
}

/// Plans edits strictly for top-level blocks overlapping `ranges`, avoiding
/// walking untouched blocks on large documents (`1m_long`).
pub(super) fn plan_for_ranges(
    text: &Rope,
    tree: &SyntaxTree,
    ranges: &[Range<BufferOffset>],
    options: &FormatOptions,
) -> Vec<Vec<TextEdit>> {
    let indices = top_level_indices_for_ranges(tree, ranges);
    if indices.is_empty() {
        return Vec::new();
    }
    plan_top_level_indices(text, tree, &indices, options, false)
}

/// Resolves sorted, deduplicated top-level block indices overlapping `ranges`.
pub(super) fn top_level_indices_for_ranges(
    tree: &SyntaxTree,
    ranges: &[Range<BufferOffset>],
) -> Vec<usize> {
    let count = tree.top_level_count();
    if count == 0 {
        return Vec::new();
    }
    let mut set = BTreeSet::new();
    for range in ranges {
        let start_idx = tree
            .top_level_index_at(range.start)
            .unwrap_or_else(|| count.saturating_sub(1));
        for idx in start_idx..count {
            let Some(block_range) = tree.top_level_range(idx) else {
                break;
            };
            let overlaps = if range.start == range.end {
                block_range.start <= range.start && range.start <= block_range.end
            } else {
                block_range.start < range.end && block_range.end > range.start
            };
            if overlaps {
                set.insert(idx);
            } else if block_range.start >= range.end {
                break;
            }
        }
    }
    set.into_iter().collect()
}

fn plan_top_level_indices(
    text: &Rope,
    tree: &SyntaxTree,
    indices: &[usize],
    options: &FormatOptions,
    whole_document: bool,
) -> Vec<Vec<TextEdit>> {
    let eol = first_line_ending(text);
    let live = if whole_document
        || indices
            .iter()
            .any(|&i| tree.top_level_kind(i) == Some(SyntaxKind::BlankLines))
    {
        live_range(tree)
    } else {
        BufferOffset::ZERO..BufferOffset::ZERO
    };
    let mut planner = Planner {
        sink: Sink::new(text),
        tree,
        live,
        options,
    };
    let mut groups = Vec::new();
    let count = tree.top_level_count();
    for &idx in indices {
        let Some(block) = tree.top_level_block(idx) else {
            continue;
        };
        planner.block(&block);
        if options.isolate_display_blocks {
            if idx > 0
                && !whole_document
                && let Some(prev) = tree.top_level_block(idx - 1)
            {
                spacing::isolate_display_block_pair(&mut planner.sink, &prev, &block, eol);
            }
            if idx + 1 < count
                && let Some(next) = tree.top_level_block(idx + 1)
            {
                spacing::isolate_display_block_pair(&mut planner.sink, &block, &next, eol);
            }
        }
        let edits = planner.sink.take();
        if !edits.is_empty() {
            groups.push(edits);
        }
    }
    groups
}

/// Detects the document's dominant first line ending without scanning the whole Rope.
fn first_line_ending(text: &Rope) -> &'static str {
    use pica_buffer::TextSource as _;
    let limit = text.len().min(4096);
    let mut end = limit;
    while end > 0 && !text.is_char_boundary(BufferOffset::new(end)) {
        end -= 1;
    }
    let sample = text.slice(BufferOffset::ZERO..BufferOffset::new(end));
    if let Some(pos) = sample.find('\n') {
        if pos > 0 && sample.as_bytes()[pos - 1] == b'\r' {
            return "\r\n";
        }
        return "\n";
    }
    if sample.contains('\r') { "\r" } else { "\n" }
}

/// The span from the first to the last block that is not a blank run.
fn live_range(tree: &SyntaxTree) -> Range<BufferOffset> {
    let mut content = (0..tree.top_level_count())
        .filter(|&index| tree.top_level_kind(index) != Some(SyntaxKind::BlankLines));
    let Some(first) = content.next().and_then(|i| tree.top_level_range(i)) else {
        return BufferOffset::ZERO..BufferOffset::ZERO;
    };
    let end = content
        .next_back()
        .and_then(|i| tree.top_level_range(i))
        .map_or(first.end, |range| range.end);
    first.start..end
}

struct Planner<'a> {
    sink: Sink<'a>,
    tree: &'a SyntaxTree,
    live: Range<BufferOffset>,
    options: &'a FormatOptions,
}

impl Planner<'_> {
    fn block(&mut self, node: &RedNode) {
        match node.kind() {
            SyntaxKind::BlankLines => blank::plan(&mut self.sink, node, &self.live),
            SyntaxKind::Paragraph => self.text_lines(node),
            SyntaxKind::Heading => {
                spacing::heading(&mut self.sink, node);
                self.text_lines(node);
            }
            SyntaxKind::Table => table::plan(&mut self.sink, node),
            SyntaxKind::ListItem => {
                spacing::list_item(&mut self.sink, node);
                if self.options.normalize_list_indent {
                    spacing::nested_list_indent(&mut self.sink, node);
                }
                self.children(node);
            }
            SyntaxKind::BlockQuote => {
                if self.options.normalize_quote_prefix {
                    spacing::blockquote_prefixes(&mut self.sink, node);
                }
                self.children(node);
            }
            SyntaxKind::Callout | SyntaxKind::List | SyntaxKind::FootnoteDefinition => {
                self.children(node);
            }
            _ => {}
        }
    }

    fn children(&mut self, node: &RedNode) {
        for child in node.child_nodes() {
            self.block(&child);
        }
    }

    /// Removes the whitespace before the line endings of a paragraph or
    /// heading, except a hard break's.
    fn text_lines(&mut self, node: &RedNode) {
        let children: Vec<RedElement> = node.children().collect();
        for (index, element) in children.iter().enumerate() {
            match element {
                RedElement::Token(token)
                    if token.kind() == TokenKind::Whitespace
                        && spacing::ends_line(children.get(index + 1)) =>
                {
                    self.sink.trim_end(token.range());
                }
                RedElement::Node(content) if content.kind() == SyntaxKind::InlineContent => {
                    let resolved = self.tree.inline(self.sink.text(), content);
                    self.inline_lines(&resolved);
                    if self.options.cjk_spacing {
                        cjk_spacing::plan_inline(&mut self.sink, self.tree, &resolved);
                    }
                }
                _ => {}
            }
        }
    }

    /// Looks through resolved inline structure for soft breaks. Code spans,
    /// math, raw HTML and destinations keep their bytes; a hard break is its
    /// own node and is never visited.
    fn inline_lines(&mut self, node: &RedNode) {
        let children: Vec<RedElement> = node.children().collect();
        for (index, element) in children.iter().enumerate() {
            match element {
                RedElement::Token(token)
                    if token.kind() == TokenKind::Whitespace
                        && spacing::ends_line(children.get(index + 1)) =>
                {
                    self.sink.trim_end(token.range());
                }
                RedElement::Node(inner) => match inner.kind() {
                    SyntaxKind::Emphasis
                    | SyntaxKind::Strong
                    | SyntaxKind::Strikethrough
                    | SyntaxKind::Highlight
                    | SyntaxKind::Superscript
                    | SyntaxKind::Subscript
                    | SyntaxKind::LinkText => self.inline_lines(inner),
                    SyntaxKind::Link => {
                        for text in inner
                            .child_nodes()
                            .filter(|child| child.kind() == SyntaxKind::LinkText)
                        {
                            self.inline_lines(&text);
                        }
                    }
                    _ => {}
                },
                RedElement::Token(_) => {}
            }
        }
    }
}
