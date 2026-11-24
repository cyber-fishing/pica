//! The parts of a heading that commands act on.

use std::ops::Range;

use pica_buffer::BufferOffset;
use pica_markdown::{RedElement, RedNode, SyntaxKind, TokenKind};

/// The marker structure of an ATX or setext `Heading`.
#[derive(Clone, Debug)]
pub(crate) struct HeadingParts {
    /// The opening `#` run of an ATX heading; `None` for a setext heading.
    pub(crate) open: Option<Range<BufferOffset>>,
    /// Where the heading text starts: after the opening marker and the
    /// whitespace following it (for a setext heading, the heading start).
    pub(crate) content_start: BufferOffset,
    /// The `InlineContent` range, if the heading has text.
    pub(crate) inline: Option<Range<BufferOffset>>,
    /// An ATX closing `#` run together with the whitespace before it.
    pub(crate) close: Option<Range<BufferOffset>>,
    /// The setext underline marker.
    pub(crate) underline: Option<Range<BufferOffset>>,
}

impl HeadingParts {
    /// Reads the markers of `heading`.
    pub(crate) fn of(heading: &RedNode) -> Self {
        let children: Vec<RedElement> = heading.children().collect();
        let inline = children.iter().find_map(|child| match child {
            RedElement::Node(node) if node.kind() == SyntaxKind::InlineContent => {
                Some(node.range())
            }
            _ => None,
        });
        let markers: Vec<(usize, Range<BufferOffset>)> = children
            .iter()
            .enumerate()
            .filter_map(|(index, child)| match child {
                RedElement::Node(node) if node.kind() == SyntaxKind::HeadingMarker => {
                    Some((index, node.range()))
                }
                _ => None,
            })
            .collect();
        let after_text = |marker: &Range<BufferOffset>| {
            inline.as_ref().is_some_and(|text| text.end <= marker.start)
        };
        let start = heading.range().start;
        match markers.as_slice() {
            [(_, marker)] if inline.is_some() && after_text(marker) => Self {
                open: None,
                content_start: start,
                inline,
                close: None,
                underline: Some(marker.clone()),
            },
            [(first_index, first), rest @ ..] => {
                let gap_end = match children.get(first_index + 1) {
                    Some(RedElement::Token(token)) if token.kind() == TokenKind::Whitespace => {
                        token.range().end
                    }
                    _ => first.end,
                };
                let content_start = inline.as_ref().map_or(gap_end, |text| text.start);
                let close = rest.first().map(|(index, marker)| {
                    let before = index
                        .checked_sub(1)
                        .and_then(|before| children.get(before))
                        .filter(|child| {
                            matches!(child, RedElement::Token(token) if token.kind() == TokenKind::Whitespace)
                        })
                        .map_or(marker.start, |child| child.range().start);
                    before..marker.end
                });
                Self {
                    open: Some(first.clone()),
                    content_start,
                    inline,
                    close,
                    underline: None,
                }
            }
            [] => Self {
                open: None,
                content_start: start,
                inline,
                close: None,
                underline: None,
            },
        }
    }
}
