//! Turns the flat span list of the inline parser into a green tree.
//!
//! The spans of one inline run are laminar, so a single pass over them in
//! document order with an explicit stack of open nodes builds the tree; no
//! recursion depends on the input. Every byte that no span claims is lexed
//! into bare tokens, and the `ContainerPrefix` nodes that the block parser
//! left inside the content are put back where they were.

use std::sync::Arc;

use super::autolink::find_extended;
use super::span::{Inner, Shape, Span};
use crate::green::{GreenChild, GreenNode, NodeFlags};
use crate::lexer::tokenize;
use crate::syntax_kind::SyntaxKind;
use crate::text::sub;

/// The deepest nesting of inline nodes. Spans that would nest deeper are
/// flattened into their parent as plain tokens, which keeps every recursive
/// consumer of the tree (rendering, dropping, comparing) within a bounded
/// stack on hostile input.
pub(super) const MAX_DEPTH: usize = 64;

/// A `ContainerPrefix` node that sat inside the content, with the position in
/// the virtual text (the content without prefixes) where it belongs.
pub(super) struct Gap {
    /// The virtual offset at which the prefix has to be re-inserted.
    pub at: usize,
    /// The prefix node.
    pub node: Arc<GreenNode>,
}

/// An inline node that is still being filled with children.
struct Frame {
    kind: SyntaxKind,
    children: Vec<GreenChild>,
    /// The virtual offset up to which this frame has emitted its content.
    cursor: usize,
    /// The start of the closing part.
    close_start: usize,
    /// The end of the node.
    end: usize,
    close_kind: Option<SyntaxKind>,
}

/// Builds the `InlineContent` node for `text` from `spans`.
pub(super) struct Builder<'a> {
    text: &'a str,
    gaps: Vec<Gap>,
    next_gap: usize,
    autolinks: bool,
    stack: Vec<Frame>,
    /// The end of the last span dropped for exceeding [`MAX_DEPTH`]; every
    /// span that starts before it belongs to the dropped subtree.
    dropped_until: usize,
}

impl<'a> Builder<'a> {
    /// Creates a builder; `autolinks` enables GFM extended autolinks in plain
    /// text outside links.
    pub fn new(text: &'a str, gaps: Vec<Gap>, autolinks: bool) -> Self {
        Self {
            text,
            gaps,
            next_gap: 0,
            autolinks,
            stack: Vec::new(),
            dropped_until: 0,
        }
    }

    /// Builds the tree. `spans` need not be sorted.
    pub fn build(mut self, mut spans: Vec<Span>) -> Arc<GreenNode> {
        spans.sort_by_key(|span| (span.start, std::cmp::Reverse(span.end), span.nesting_rank()));
        let total = self.text.len();
        self.stack.push(Frame {
            kind: SyntaxKind::InlineContent,
            children: Vec::new(),
            cursor: 0,
            close_start: total,
            end: total,
            close_kind: None,
        });
        if let Some(root) = self.stack.last_mut() {
            Self::flush(&mut self.gaps, &mut self.next_gap, &mut root.children, 0);
        }
        for span in spans {
            self.add(span);
        }
        while self.stack.len() > 1 {
            self.finish_top();
        }
        self.finish_root(total)
    }

    /// Appends every unplaced prefix at or before `upto` to `out`.
    fn flush(gaps: &mut [Gap], next: &mut usize, out: &mut Vec<GreenChild>, upto: usize) {
        while let Some(gap) = gaps.get(*next).filter(|gap| gap.at <= upto) {
            out.push(GreenChild::Node(Arc::clone(&gap.node)));
            *next += 1;
        }
    }

    /// Lexes `text[from..to]` into `out`, re-inserting prefixes that lie
    /// inside the range or end it.
    fn lex(&mut self, out: &mut Vec<GreenChild>, from: usize, to: usize) {
        let mut at = from;
        while at < to {
            let chunk_end = self
                .gaps
                .get(self.next_gap..)
                .and_then(|rest| {
                    rest.iter()
                        .map(|gap| gap.at)
                        .take_while(|&g| g < to)
                        .find(|&g| g > at)
                })
                .unwrap_or(to);
            for token in tokenize(sub(self.text, at, chunk_end)) {
                out.push(GreenChild::Token(token));
                at += token.len as usize;
                Self::flush(&mut self.gaps, &mut self.next_gap, out, at);
            }
            if at < chunk_end {
                // The chunk ends on character boundaries, so the lexer always
                // consumes all of it; moving on keeps a logic error from
                // turning into an endless loop.
                debug_assert!(false, "lexer consumed less than the chunk");
                at = chunk_end;
            }
        }
    }

    /// Lexes a range into a node of `kind`, or bare when `kind` is `None`.
    fn lex_role(
        &mut self,
        out: &mut Vec<GreenChild>,
        kind: Option<SyntaxKind>,
        from: usize,
        to: usize,
    ) {
        if to <= from {
            return;
        }
        match kind {
            None => self.lex(out, from, to),
            Some(kind) => {
                let mut tokens = Vec::new();
                self.lex(&mut tokens, from, to);
                out.push(GreenChild::Node(node(kind, tokens)));
            }
        }
    }

    /// Emits plain text `[from, to)` into the innermost open node, turning
    /// GFM extended autolinks into `Autolink` nodes when enabled and not
    /// inside a link.
    fn emit_plain(&mut self, from: usize, to: usize) {
        if to <= from {
            return;
        }
        let in_link = self.stack.iter().any(|frame| {
            matches!(
                frame.kind,
                SyntaxKind::Link | SyntaxKind::Image | SyntaxKind::LinkText
            )
        });
        let links = if self.autolinks && !in_link {
            find_extended(self.text, from, to)
        } else {
            Vec::new()
        };
        let Some(mut frame) = self.stack.pop() else {
            return;
        };
        let mut at = from;
        for link in links {
            self.lex(&mut frame.children, at, link.start);
            let mut tokens = Vec::new();
            self.lex(&mut tokens, link.start, link.end);
            frame
                .children
                .push(GreenChild::Node(node(SyntaxKind::Autolink, tokens)));
            at = link.end;
        }
        self.lex(&mut frame.children, at, to);
        frame.cursor = to;
        self.stack.push(frame);
    }

    /// Places one span.
    fn add(&mut self, span: Span) {
        if span.start < self.dropped_until {
            return;
        }
        while self.stack.len() > 1 && self.stack.last().is_some_and(|top| top.end <= span.start) {
            self.finish_top();
        }
        let Some(top) = self.stack.last() else {
            return;
        };
        // A span that is not inside the open node's content would corrupt the
        // order of the output; the parser never produces one.
        if span.start < top.cursor || span.end > top.close_start || span.end < span.start {
            debug_assert!(false, "misplaced inline span {span:?}");
            return;
        }
        let cursor = top.cursor;
        match span.shape {
            Shape::Flat => {
                self.emit_plain(cursor, span.start);
                let mut tokens = Vec::new();
                self.lex(&mut tokens, span.start, span.end);
                self.push_child(GreenChild::Node(node(span.kind, tokens)), span.end);
            }
            Shape::Delimited { .. }
                if self.stack.len() + Self::reserved(span.kind) >= MAX_DEPTH =>
            {
                // The spans are laminar, so everything that starts before
                // this span ends is nested in it and goes with it; their
                // bytes stay plain text of the open node.
                self.dropped_until = span.end;
            }
            Shape::Delimited {
                open_end,
                close_start,
                open_kind,
                close_kind,
                inner,
            } => {
                self.emit_plain(cursor, span.start);
                let mut children = Vec::new();
                self.lex_role(&mut children, open_kind, span.start, open_end);
                match inner {
                    Inner::Children => self.stack.push(Frame {
                        kind: span.kind,
                        children,
                        cursor: open_end,
                        close_start,
                        end: span.end,
                        close_kind,
                    }),
                    Inner::Raw(wrapper) => {
                        self.lex_role(&mut children, wrapper, open_end, close_start);
                        self.lex_role(&mut children, close_kind, close_start, span.end);
                        self.push_child(GreenChild::Node(node(span.kind, children)), span.end);
                    }
                }
            }
        }
    }

    /// The levels a node of `kind` needs below itself for the children that
    /// it cannot do without; a node whose required child would not fit is
    /// dropped whole, so a link never loses its `LinkText`.
    fn reserved(kind: SyntaxKind) -> usize {
        match kind {
            SyntaxKind::Link | SyntaxKind::Image | SyntaxKind::FootnoteRef => 1,
            _ => 0,
        }
    }

    /// Appends a finished child to the innermost open node.
    fn push_child(&mut self, child: GreenChild, cursor: usize) {
        if let Some(top) = self.stack.last_mut() {
            top.children.push(child);
            top.cursor = cursor;
        }
    }

    /// Completes the innermost open node and attaches it to its parent.
    fn finish_top(&mut self) {
        let Some(top) = self.stack.last() else {
            return;
        };
        let (cursor, close_start) = (top.cursor, top.close_start);
        self.emit_plain(cursor, close_start);
        let Some(mut frame) = self.stack.pop() else {
            return;
        };
        self.lex_role(
            &mut frame.children,
            frame.close_kind,
            frame.close_start,
            frame.end,
        );
        let end = frame.end;
        let child = GreenChild::Node(node(frame.kind, frame.children));
        self.push_child(child, end);
    }

    /// Completes the root frame.
    fn finish_root(mut self, total: usize) -> Arc<GreenNode> {
        let cursor = self.stack.last().map_or(total, |root| root.cursor);
        self.emit_plain(cursor, total);
        let mut children = self
            .stack
            .pop()
            .map(|root| root.children)
            .unwrap_or_default();
        Self::flush(
            &mut self.gaps,
            &mut self.next_gap,
            &mut children,
            usize::MAX,
        );
        node(SyntaxKind::InlineContent, children)
    }
}

/// Builds a node without flags.
fn node(kind: SyntaxKind, children: Vec<GreenChild>) -> Arc<GreenNode> {
    GreenNode::new(kind, NodeFlags::empty(), children)
}
