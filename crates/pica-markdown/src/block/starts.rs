//! Phase 2: block starts, and the container block starts themselves.
//!
//! The order of the checks follows the CommonMark reference implementation;
//! the GFM and Pica rules are slotted in where `cmark-gfm` tries them.

use pica_buffer::TextSource;

use super::build::{node, push_tokens, role, skip_spaces};
use super::open::{ListData, OpenKind};
use super::{Parser, Step, list};
use crate::green::GreenChild;
use crate::refs::normalize_label;
use crate::syntax_kind::SyntaxKind;
use crate::text::{Cursor, is_space_or_tab, sub};

/// The deepest stack of open blocks that may still gain a container.
///
/// CommonMark sets no limit, but trees of unbounded depth would make every
/// recursive consumer (dropping, comparing or hashing green nodes) overflow
/// the stack on hostile input. Past this depth, `>`, list and footnote
/// markers are ordinary paragraph text. The rule depends only on the text,
/// so incremental reparsing stays equivalent to a full parse.
const MAX_OPEN_BLOCKS: usize = 96;

/// A block-start check.
type StartFn<'s, S> = fn(&mut Parser<'s, S>, usize, &mut Cursor<'_>) -> Step;

impl<'s, S: TextSource + ?Sized> Parser<'s, S> {
    /// Tries every block start in order against the line at the cursor.
    /// `container` is the index of the deepest matched or opened block.
    pub(super) fn try_start(&mut self, container: usize, cur: &mut Cursor<'_>) -> Step {
        let starts: [StartFn<'s, S>; 11] = [
            Self::start_block_quote,
            Self::start_atx_heading,
            Self::start_fenced_code,
            Self::start_math_block,
            Self::start_html_block,
            Self::start_setext_heading,
            Self::start_thematic_break,
            Self::start_footnote_definition,
            Self::start_list_item,
            Self::start_indented_code,
            Self::start_table,
        ];
        for start in starts {
            let step = start(self, container, cur);
            if step != Step::No {
                return step;
            }
        }
        Step::No
    }

    /// Returns the open-block kind at `index`.
    pub(super) fn kind_at(&self, index: usize) -> Option<&OpenKind> {
        self.stack.get(index).map(|block| &block.kind)
    }

    /// Stores `children` as the first children of the new tip.
    fn set_tip_children(&mut self, children: Vec<GreenChild>) {
        if let Some(tip) = self.stack.last_mut() {
            tip.children.extend(children);
        }
    }

    /// Returns `true` while another container may be opened.
    fn can_nest(&self) -> bool {
        self.stack.len() < MAX_OPEN_BLOCKS
    }

    fn start_block_quote(&mut self, _container: usize, cur: &mut Cursor<'_>) -> Step {
        if !self.can_nest() || cur.indented || cur.byte(cur.next_nonspace) != Some(b'>') {
            return Step::No;
        }
        let indent_start = self.mark;
        let marker_start = cur.next_nonspace;
        cur.advance_next_nonspace();
        cur.advance_offset(1, false);
        if is_space_or_tab(cur.byte(cur.offset)) {
            cur.advance_offset(1, true);
        }
        self.close_unmatched();
        self.add_child(OpenKind::BlockQuote(false));
        let mut children = self.take_lead();
        push_tokens(&mut children, sub(cur.text, indent_start, marker_start));
        children.push(role(
            SyntaxKind::QuoteMarker,
            sub(cur.text, marker_start, cur.offset),
        ));
        self.mark = cur.offset;
        self.set_tip_children(children);
        Step::Container
    }

    fn start_footnote_definition(&mut self, _container: usize, cur: &mut Cursor<'_>) -> Step {
        if !self.dialect.footnotes || !self.can_nest() || cur.indented {
            return Step::No;
        }
        let rest = cur.rest_from(cur.next_nonspace);
        let Some(label) = rest.strip_prefix("[^") else {
            return Step::No;
        };
        let label_len = label.find([']', ' ', '\t', '\0']).unwrap_or(label.len());
        if label_len == 0
            || !label
                .get(label_len..)
                .is_some_and(|tail| tail.starts_with("]:"))
        {
            return Step::No;
        }
        let label = sub(label, 0, label_len);
        let marker_start = cur.next_nonspace;
        let marker_end = marker_start + label_len + 4;
        let content_start = skip_spaces(cur.text, marker_end);

        let indent_start = self.mark;
        cur.advance_next_nonspace();
        cur.advance_to(content_start);
        self.close_unmatched();
        self.add_child(OpenKind::Footnote);
        let mut children = self.take_lead();
        push_tokens(&mut children, sub(cur.text, indent_start, marker_start));
        let mut marker = Vec::new();
        push_tokens(&mut marker, "[^");
        marker.push(role(SyntaxKind::FootnoteId, label));
        push_tokens(&mut marker, "]:");
        children.push(GreenChild::Node(node(SyntaxKind::FootnoteMarker, marker)));
        push_tokens(&mut children, sub(cur.text, marker_end, content_start));
        self.mark = content_start;
        if let Some(tip) = self.stack.last_mut() {
            tip.refs.footnotes.push(normalize_label(label));
            tip.children.extend(children);
        }
        Step::Container
    }

    fn start_list_item(&mut self, container: usize, cur: &mut Cursor<'_>) -> Step {
        let in_list = matches!(self.kind_at(container), Some(OpenKind::List(_)));
        let in_paragraph = matches!(self.kind_at(container), Some(OpenKind::Paragraph(_)));
        let inside_list_item = self.stack[..container]
            .iter()
            .any(|block| matches!(block.kind, OpenKind::Item(_)));
        let allow_empty_nested = self.dialect.empty_nested_list_items && inside_list_item;
        if !self.can_nest() || (cur.indented && !in_list) || cur.indent >= 4 {
            return Step::No;
        }
        let rest = cur.rest_from(cur.next_nonspace);
        let Some(marker) = list::parse_marker(rest, in_paragraph, allow_empty_nested) else {
            return Step::No;
        };
        let marker_offset = cur.indent;
        let indent_start = self.mark;
        let marker_start = cur.next_nonspace;
        cur.advance_next_nonspace();
        cur.advance_offset(marker.len, true);
        let marker_end = cur.offset;

        // Padding (CommonMark §5.2): 1–4 columns of spaces after the marker
        // count; 5 or more mean the content is indented code.
        let spaces_start_column = cur.column;
        let spaces_start_offset = cur.offset;
        loop {
            cur.advance_offset(1, true);
            if cur.column - spaces_start_column >= 5 || !is_space_or_tab(cur.byte(cur.offset)) {
                break;
            }
        }
        let blank_item = cur.offset >= cur.text.len();
        let spaces_after = cur.column - spaces_start_column;
        let padding = if !(1..5).contains(&spaces_after) || blank_item {
            cur.column = spaces_start_column;
            cur.offset = spaces_start_offset;
            if is_space_or_tab(cur.byte(cur.offset)) {
                cur.advance_offset(1, true);
            }
            marker.len + 1
        } else {
            marker.len + spaces_after
        };
        let data = ListData {
            marker: marker.marker,
            ordered: marker.ordered,
            marker_offset,
            padding,
        };

        self.close_unmatched();
        let continues_list = matches!(self.stack.last().map(|tip| &tip.kind), Some(OpenKind::List(list)) if list.matches(&data));
        if !continues_list {
            self.add_child(OpenKind::List(data));
        }
        self.add_child(OpenKind::Item(data));
        let mut children = self.take_lead();
        push_tokens(&mut children, sub(cur.text, indent_start, marker_start));
        children.push(role(
            SyntaxKind::ListMarker,
            sub(cur.text, marker_start, marker_end),
        ));
        push_tokens(&mut children, sub(cur.text, marker_end, cur.offset));
        self.mark = cur.offset;
        self.set_tip_children(children);
        Step::Container
    }
}
