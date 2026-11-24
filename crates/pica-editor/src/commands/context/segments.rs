//! The container prefix of one line: quote markers, list markers and the
//! indentation that belongs to a container.

use std::ops::Range;

use pica_buffer::{BufferOffset, Rope, TextSource};
use pica_markdown::{SyntaxKind, TokenKind};

use crate::DocumentSession;

/// What one prefix segment is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SegmentKind {
    /// A block quote marker (`>` and its optional space).
    Quote,
    /// Whitespace that indents the line for a container.
    Indent,
    /// A list item marker (`-`, `1.`).
    ListMarker,
    /// The whitespace between a list marker and the item's content.
    ListGap,
}

/// One piece of a line's container prefix.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Segment {
    /// What the piece is.
    pub(crate) kind: SegmentKind,
    /// Its byte range.
    pub(crate) range: Range<BufferOffset>,
}

/// Returns the prefix segments of `line`, in order, read from the syntax
/// tree. The prefix is the run of marker and indentation tokens at the start
/// of the line; it ends where the line's content (or a task checkbox)
/// starts.
pub(crate) fn line_segments(session: &DocumentSession, line: &Range<BufferOffset>) -> Vec<Segment> {
    let tree = session.syntax();
    let mut segments = Vec::new();
    let mut position = line.start;
    while position < line.end {
        let Some(token) = tree
            .top_level_block_at(position)
            .and_then(|block| block.token_at_offset(position))
        else {
            break;
        };
        let token_range = token.range();
        if token_range.start != position {
            break;
        }
        let parent = token.parent();
        let segment = match (parent.kind(), token.kind()) {
            (SyntaxKind::QuoteMarker, _) if parent.range().start == position => Segment {
                kind: SegmentKind::Quote,
                range: parent.range(),
            },
            (SyntaxKind::ListMarker, _) if parent.range().start == position => Segment {
                kind: SegmentKind::ListMarker,
                range: parent.range(),
            },
            (SyntaxKind::ContainerPrefix, TokenKind::Whitespace) => Segment {
                kind: SegmentKind::Indent,
                range: token_range,
            },
            (SyntaxKind::ListItem, TokenKind::Whitespace) => {
                let after_marker = parent
                    .child_nodes()
                    .find(|child| child.kind() == SyntaxKind::ListMarker)
                    .is_some_and(|marker| marker.range().end <= position);
                Segment {
                    kind: if after_marker {
                        SegmentKind::ListGap
                    } else {
                        SegmentKind::Indent
                    },
                    range: token_range,
                }
            }
            _ => break,
        };
        if segment.range.end <= position {
            break;
        }
        position = segment.range.end;
        segments.push(segment);
    }
    segments
}

/// Returns the text a continuation line starts with for `segments`: quote
/// markers and indentation verbatim, list markers and their gap as spaces of
/// the same width.
pub(crate) fn continuation_text(text: &Rope, segments: &[Segment]) -> String {
    let mut out = String::new();
    for segment in segments {
        let source = text.slice(segment.range.clone());
        match segment.kind {
            SegmentKind::Quote | SegmentKind::Indent => out.push_str(&source),
            SegmentKind::ListMarker | SegmentKind::ListGap => {
                out.extend(std::iter::repeat_n(' ', source.chars().count()));
            }
        }
    }
    out
}
