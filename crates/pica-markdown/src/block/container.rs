//! Phase 1: matching the continuation of the open blocks on a new line.
//!
//! Container blocks (block quotes, list items, footnote definitions) consume
//! their continuation markers here; those bytes become the line's
//! `ContainerPrefix`. Leaf blocks only decide whether they continue: their
//! own indentation stays part of their content.

use pica_buffer::TextSource;

use super::build::{push_tokens, role};
use super::open::OpenKind;
use super::{Parser, Step, table};
use crate::syntax_kind::SyntaxKind;
use crate::text::{Cursor, is_space_or_tab, sub};

/// Columns of indentation that continue a footnote definition.
const FOOTNOTE_INDENT: usize = 4;

impl<S: TextSource + ?Sized> Parser<'_, S> {
    /// Checks whether the open block at `index` continues on this line.
    pub(super) fn continue_block(&mut self, index: usize, cur: &mut Cursor<'_>) -> Step {
        let Some(block) = self.stack.get(index) else {
            return Step::No;
        };
        match &block.kind {
            OpenKind::Document | OpenKind::List(_) => Step::Container,
            OpenKind::BlockQuote(_) => {
                if cur.indented || cur.byte(cur.next_nonspace) != Some(b'>') {
                    return Step::No;
                }
                self.prefix_bytes(cur, cur.next_nonspace);
                let marker_start = cur.next_nonspace;
                cur.advance_next_nonspace();
                cur.advance_offset(1, false);
                if is_space_or_tab(cur.byte(cur.offset)) {
                    cur.advance_offset(1, true);
                }
                self.prefix.push(role(
                    SyntaxKind::QuoteMarker,
                    sub(cur.text, marker_start, cur.offset),
                ));
                self.mark = cur.offset;
                Step::Container
            }
            OpenKind::Item(data) => {
                let width = data.marker_offset + data.padding;
                if cur.blank {
                    if block.blocks == 0 {
                        return Step::No;
                    }
                    cur.advance_next_nonspace();
                } else if cur.indent >= width {
                    cur.advance_offset(width, true);
                } else {
                    return Step::No;
                }
                self.prefix_bytes(cur, cur.offset);
                Step::Container
            }
            OpenKind::Footnote => {
                if cur.indent >= FOOTNOTE_INDENT {
                    cur.advance_offset(FOOTNOTE_INDENT, true);
                } else if cur.blank {
                    cur.advance_next_nonspace();
                } else {
                    return Step::No;
                }
                self.prefix_bytes(cur, cur.offset);
                Step::Container
            }
            OpenKind::Paragraph(_) => {
                if cur.blank {
                    Step::No
                } else {
                    Step::Container
                }
            }
            OpenKind::Html(kind) => {
                if cur.blank && (*kind == 6 || *kind == 7) {
                    Step::No
                } else {
                    Step::Container
                }
            }
            OpenKind::IndentedCode(_) => {
                if cur.indent >= 4 {
                    cur.advance_offset(4, true);
                } else if cur.blank {
                    cur.advance_next_nonspace();
                } else {
                    return Step::No;
                }
                Step::Container
            }
            OpenKind::Table => {
                if !cur.blank && table::parse_row(cur.rest_from(cur.next_nonspace)).is_some() {
                    Step::Container
                } else {
                    Step::No
                }
            }
            OpenKind::Fence(_) => self.continue_fence(index, cur),
        }
    }

    /// Moves the bytes from the mark to `end` into the line prefix.
    fn prefix_bytes(&mut self, cur: &Cursor<'_>, end: usize) {
        if end > self.mark {
            push_tokens(&mut self.prefix, sub(cur.text, self.mark, end));
            self.mark = end;
        }
    }
}
