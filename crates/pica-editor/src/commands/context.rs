//! Shared "where is the caret" queries for the structural commands.
//!
//! Every command reads structure through this module: the innermost leaf
//! block, the enclosing containers, the line the caret is on, the container
//! prefix of a line and the line ending to use. Nothing here scans Markdown
//! syntax in the text; it walks the concrete syntax tree.

mod heading;
mod item;
mod segments;

use std::ops::Range;

use pica_buffer::{Bias, BufferOffset, LineEnding, Rope, Selection, SelectionSet, TextSource};
use pica_markdown::{RedNode, SyntaxKind, SyntaxTree};

use crate::{DocumentSession, PaneState};

pub(crate) use heading::HeadingParts;
pub(crate) use item::ItemParts;
pub(crate) use segments::{Segment, SegmentKind, continuation_text, line_segments};

/// Returns `true` for the leaf block kinds: blocks that hold text or code and
/// have no block children.
fn is_leaf_block(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::BlankLines
            | SyntaxKind::Paragraph
            | SyntaxKind::Heading
            | SyntaxKind::ThematicBreak
            | SyntaxKind::FencedCodeBlock
            | SyntaxKind::IndentedCodeBlock
            | SyntaxKind::MathBlock
            | SyntaxKind::HtmlBlock
            | SyntaxKind::LinkReferenceDefinition
            | SyntaxKind::Frontmatter
            | SyntaxKind::Table
    )
}

/// Returns `true` for the container kinds whose lines carry a prefix.
fn is_container(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::BlockQuote | SyntaxKind::Callout | SyntaxKind::ListItem
    )
}

/// Returns the selections of `pane` with every end moved to a grapheme
/// cluster boundary, so edits built from them never split a cluster.
pub(crate) fn snapped_selections(session: &DocumentSession, pane: &PaneState) -> SelectionSet {
    let text = session.text();
    let snap = |offset: BufferOffset| {
        let offset = text.clip_offset(offset, Bias::Left);
        if text.is_grapheme_boundary(offset) {
            offset
        } else {
            text.prev_grapheme_boundary(offset)
        }
    };
    let selections = pane.selections();
    let map = |selection: &Selection| Selection::new(snap(selection.anchor), snap(selection.head));
    SelectionSet::new(
        map(&selections.primary()),
        selections
            .selections()
            .iter()
            .enumerate()
            .filter(|&(index, _)| index != selections.primary_index())
            .map(|(_, selection)| map(selection)),
    )
}

/// Returns the caret when `selections` is exactly one empty selection.
pub(crate) fn single_caret(selections: &SelectionSet) -> Option<BufferOffset> {
    match selections.selections() {
        [only] if only.is_empty() => Some(only.head),
        _ => None,
    }
}

/// Returns the selection when `selections` holds exactly one.
pub(crate) fn single_selection(selections: &SelectionSet) -> Option<Selection> {
    match selections.selections() {
        [only] => Some(*only),
        _ => None,
    }
}

/// Returns the zero-based row containing `offset`.
pub(crate) fn row_of(text: &Rope, offset: BufferOffset) -> u32 {
    text.offset_to_point(offset).row
}

/// Returns the line ending the line `line` of `session` is terminated with,
/// or the document's own style when the line is the last and unterminated.
pub(crate) fn line_ending_of(session: &DocumentSession, line: &Range<BufferOffset>) -> LineEnding {
    let text = session.text();
    if line.end < text.end() && text.slice(line.end..line.end + 1) == "\r" {
        LineEnding::Crlf
    } else if line.end < text.end() {
        LineEnding::Lf
    } else {
        session.metadata().line_ending
    }
}

/// Returns the innermost nodes containing `offset`, outermost first. The
/// first one is the top-level block.
fn chain_at(tree: &SyntaxTree, offset: BufferOffset) -> Vec<RedNode> {
    let Some(top) = tree.top_level_block_at(offset) else {
        return Vec::new();
    };
    let mut chain = vec![top];
    while let Some(current) = chain.last() {
        let end = current.range().end;
        let next = current
            .child_nodes()
            .find(|child| {
                let range = child.range();
                range.start <= offset && offset < range.end
            })
            .or_else(|| {
                // The end of the document belongs to the last node that ends
                // there.
                (offset == end)
                    .then(|| current.child_nodes().last())
                    .flatten()
                    .filter(|child| child.range().end == offset)
            });
        match next {
            Some(node) => chain.push(node),
            None => break,
        }
    }
    chain
}

/// The syntax around one caret position.
pub(crate) struct Context<'a> {
    session: &'a DocumentSession,
    caret: BufferOffset,
    line: Range<BufferOffset>,
    chain: Vec<RedNode>,
}

impl<'a> Context<'a> {
    /// Builds the context of `caret`.
    pub(crate) fn new(session: &'a DocumentSession, caret: BufferOffset) -> Self {
        let text = session.text();
        let caret = text.clip_offset(caret, Bias::Left);
        let line = text.line_range(row_of(text, caret)).unwrap_or(caret..caret);
        // The empty row after a final line ending is outside every block.
        let after_final_break =
            caret == text.end() && line.start == caret && caret > BufferOffset::ZERO;
        let chain = if after_final_break {
            Vec::new()
        } else {
            chain_at(session.syntax(), caret)
        };
        Self {
            session,
            caret,
            line,
            chain,
        }
    }

    /// Returns the session.
    pub(crate) fn session(&self) -> &'a DocumentSession {
        self.session
    }

    /// Returns the text.
    pub(crate) fn text(&self) -> &'a Rope {
        self.session.text()
    }

    /// Returns the caret.
    pub(crate) fn caret(&self) -> BufferOffset {
        self.caret
    }

    /// Returns the caret's row.
    pub(crate) fn row(&self) -> u32 {
        row_of(self.text(), self.caret)
    }

    /// Returns the caret's line without its terminator.
    pub(crate) fn line(&self) -> Range<BufferOffset> {
        self.line.clone()
    }

    /// Returns the line ending to insert at the caret: the one that
    /// terminates the caret's line, else the document's.
    pub(crate) fn eol(&self) -> &'static str {
        line_ending_of(self.session, &self.line).as_str()
    }

    /// Returns the innermost leaf block containing the caret.
    pub(crate) fn leaf(&self) -> Option<&RedNode> {
        self.chain
            .iter()
            .rev()
            .find(|node| is_leaf_block(node.kind()))
    }

    /// Returns the innermost node of one of `kinds` containing the caret.
    pub(crate) fn enclosing(&self, kinds: &[SyntaxKind]) -> Option<&RedNode> {
        self.chain
            .iter()
            .rev()
            .find(|node| kinds.contains(&node.kind()))
    }

    /// Returns the enclosing quote, callout and list item nodes, outermost
    /// first.
    pub(crate) fn containers(&self) -> Vec<&RedNode> {
        self.chain
            .iter()
            .filter(|node| is_container(node.kind()))
            .collect()
    }

    /// Returns the container prefix segments of the caret's line.
    pub(crate) fn segments(&self) -> Vec<Segment> {
        line_segments(self.session, &self.line)
    }

    /// Returns the container prefix segments of the line holding `offset`.
    pub(crate) fn segments_at(&self, offset: BufferOffset) -> Vec<Segment> {
        let text = self.text();
        text.line_range(row_of(text, offset))
            .map(|line| line_segments(self.session, &line))
            .unwrap_or_default()
    }

    /// Returns the text a new line inside the caret's containers starts
    /// with: the caret line's quote markers and indentation, list markers
    /// replaced by spaces. A line without prefix (a lazy continuation) falls
    /// back to the prefix of the first line of its leaf block.
    pub(crate) fn continuation_prefix(&self) -> String {
        let own = self.segments();
        if !own.is_empty() {
            return continuation_text(self.text(), &own);
        }
        let Some(leaf) = self.leaf() else {
            return String::new();
        };
        let text = self.text();
        let first = text
            .line_range(row_of(text, leaf.range().start))
            .unwrap_or(self.line.clone());
        continuation_text(text, &line_segments(self.session, &first))
    }

    /// Returns `true` when only whitespace follows `prefix_end` on the line.
    pub(crate) fn is_blank_after(&self, prefix_end: BufferOffset) -> bool {
        self.text()
            .slice(prefix_end..self.line.end.max(prefix_end))
            .chars()
            .all(char::is_whitespace)
    }
}

/// Returns the offset where the prefix described by `segments` ends, or
/// `line_start` when there is none.
pub(crate) fn prefix_end(segments: &[Segment], line_start: BufferOffset) -> BufferOffset {
    segments
        .last()
        .map_or(line_start, |segment| segment.range.end)
}

/// Returns the resolved `InlineContent` node that contains `range`
/// (boundaries included), or `None` when the range is not inside one inline
/// content. A caret in the trailing whitespace of a paragraph or heading
/// line, which the syntax tree keeps outside the inline content, counts as
/// inside the content that precedes it.
pub(crate) fn inline_content_containing(
    session: &DocumentSession,
    range: &Range<BufferOffset>,
) -> Option<RedNode> {
    let mut pending = vec![session.syntax().top_level_block_at(range.start)?];
    let mut trailing = None;
    while let Some(node) = pending.pop() {
        let node_range = node.range();
        if node_range.start > range.start || node_range.end < range.end {
            continue;
        }
        match node.kind() {
            SyntaxKind::InlineContent => {
                return Some(session.syntax().inline(session.text(), &node));
            }
            SyntaxKind::Paragraph | SyntaxKind::Heading if range.is_empty() => {
                trailing = node
                    .child_nodes()
                    .filter(|child| child.kind() == SyntaxKind::InlineContent)
                    .find(|child| child.range().end <= range.start);
            }
            _ => {}
        }
        pending.extend(node.child_nodes());
    }
    let content = trailing?;
    // Only whitespace may separate the content from the caret.
    let gap = session.text().slice(content.range().end..range.start);
    gap.chars()
        .all(|c| c.is_whitespace() && c != '\n' && c != '\r')
        .then(|| session.syntax().inline(session.text(), &content))
}
