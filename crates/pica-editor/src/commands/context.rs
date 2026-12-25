//! Shared "where is the caret" queries for the structural commands.
//!
//! Every command reads structure through this module: the innermost leaf
//! block, the enclosing containers, the line the caret is on, the container
//! prefix of a line and the line ending to use. Nothing here scans Markdown
//! syntax in the text; it walks the concrete syntax tree.

mod segments;

use std::ops::Range;

use pica_buffer::{Bias, BufferOffset, LineEnding, Rope, Selection, SelectionSet, TextSource};
use pica_markdown::{RedNode, SyntaxKind};

use crate::syntax_query::{is_container, is_leaf_block, node_chain_at};
use crate::table::escaped_pipe_around;
use crate::{DocumentSession, PaneState};

pub(crate) use segments::{Segment, SegmentKind, continuation_text, line_segments};

/// Returns the selections of `pane` with every end moved to a grapheme
/// cluster boundary, so edits built from them never split a cluster.
///
/// An end between the two bytes of an escaped pipe in a table cell (`\|`)
/// moves out of it too: a caret before the backslash, a selection outwards
/// so it covers both bytes. An edit never separates the escape from its
/// pipe (#55).
pub(crate) fn snapped_selections(session: &DocumentSession, pane: &PaneState) -> SelectionSet {
    snap_selections(session, pane.selections())
}

/// Snaps an explicit selection set, for example one captured by an asynchronous
/// paste, with the same grapheme and table-escape rules as the pane's selections.
pub(crate) fn snap_selections(
    session: &DocumentSession,
    selections: &SelectionSet,
) -> SelectionSet {
    let text = session.text();
    let syntax = session.syntax();
    let snap = |offset: BufferOffset, outward: Bias| {
        let offset = text.clip_offset(offset, Bias::Left);
        let offset = if text.is_grapheme_boundary(offset) {
            offset
        } else {
            text.prev_grapheme_boundary(offset)
        };
        match (escaped_pipe_around(syntax, offset), outward) {
            (Some(pipe), Bias::Right) => pipe.end,
            (Some(pipe), Bias::Left) => pipe.start,
            (None, _) => offset,
        }
    };
    let map = |selection: &Selection| {
        if selection.is_empty() {
            return Selection::caret(snap(selection.head, Bias::Left));
        }
        let (start, end) = (
            snap(selection.start(), Bias::Left),
            snap(selection.end(), Bias::Right),
        );
        if selection.is_reversed() {
            Selection::new(end, start)
        } else {
            Selection::new(start, end)
        }
    };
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
            node_chain_at(session.syntax(), caret)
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
        self.line_ending().as_str()
    }

    pub(crate) fn line_ending(&self) -> LineEnding {
        line_ending_of(self.session, &self.line)
    }

    /// Returns the nodes containing the caret, outermost first.
    pub(crate) fn chain(&self) -> &[RedNode] {
        &self.chain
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

    /// Returns the continuation prefix contributed by containers whose
    /// line-start prefix ends at or before the caret. A caret sitting before
    /// a line's container marker (e.g. column 0 of `- date` or `> second`)
    /// does not inherit that line's marker prefix.
    pub(crate) fn continuation_prefix_before_caret(&self) -> String {
        let own = self.segments();
        if !own.is_empty() {
            let before: Vec<Segment> = own
                .into_iter()
                .take_while(|segment| segment.range.end <= self.caret)
                .collect();
            return continuation_text(self.text(), &before);
        }
        if self.caret == self.line.start {
            return String::new();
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
