//! The `LiveWysiwyg` fold rules: which syntax of a block can be hidden.
//!
//! Everything here is read from the concrete syntax tree; the text is only
//! consulted to refuse a range that would split a grapheme cluster.
//! The walk is iterative, so deeply nested documents cannot overflow the
//! stack.

use std::ops::Range;

use pica_buffer::{BufferOffset, Rope};
use pica_markdown::{
    RedElement, RedNode, RedToken, ReferenceSnapshot, SyntaxKind, SyntaxTree, TokenKind,
};

use super::FoldKind;
use super::candidates::Candidate;
use crate::syntax_query::{HeadingParts, ItemParts};

/// Returns the fold candidates of one top-level block, sorted by start, with
/// block-relative coordinates.
pub(super) fn block_candidates(
    text: &Rope,
    syntax: &SyntaxTree,
    block: &RedNode,
) -> (Vec<Candidate>, Vec<ReferenceSnapshot>) {
    let mut collector = Collector {
        text,
        base: block.range().start.get(),
        out: Vec::new(),
    };
    let mut references = Vec::new();
    let mut stack = vec![block.clone()];
    while let Some(node) = stack.pop() {
        let children: Vec<RedElement> = node.children().collect();
        let descend = match node.kind() {
            // Shown as source in this version.
            SyntaxKind::Table
            | SyntaxKind::MathBlock
            | SyntaxKind::HtmlBlock
            | SyntaxKind::Frontmatter
            | SyntaxKind::LinkReferenceDefinition
            | SyntaxKind::InlineMath
            | SyntaxKind::FootnoteRef
            | SyntaxKind::InlineHtml
            | SyntaxKind::Autolink
            | SyntaxKind::CharacterReference => Descend::None,
            SyntaxKind::ThematicBreak => {
                let owner = trimmed_range(&node);
                collector.push(owner.clone(), FoldKind::BlockMarker, Some(owner));
                Descend::None
            }
            SyntaxKind::ContainerPrefix | SyntaxKind::QuoteMarker => {
                collector.push(node.range(), FoldKind::BlockMarker, None);
                Descend::None
            }
            SyntaxKind::BlockQuote | SyntaxKind::Callout => {
                collector.leading_before(&children, SyntaxKind::QuoteMarker, None);
                Descend::All
            }
            SyntaxKind::CalloutHeader => {
                collector.callout_header(&node, &children);
                Descend::All
            }
            SyntaxKind::ListItem => {
                collector.list_item(&node);
                Descend::All
            }
            SyntaxKind::Heading => {
                collector.heading(&node);
                Descend::All
            }
            SyntaxKind::FencedCodeBlock => {
                collector.fences(&node, &children);
                Descend::All
            }
            SyntaxKind::InlineContent => {
                // The resolved inline tree replaces the unresolved tokens.
                let (resolved, snapshot) = syntax.inline_with_snapshot(text, &node);
                if !snapshot.is_empty() {
                    references.push(snapshot);
                }
                stack.extend(resolved.child_nodes().collect::<Vec<_>>().into_iter().rev());
                Descend::None
            }
            SyntaxKind::Emphasis
            | SyntaxKind::Strong
            | SyntaxKind::Strikethrough
            | SyntaxKind::Highlight
            | SyntaxKind::Superscript
            | SyntaxKind::Subscript => {
                collector.delimiters(&node, &children);
                Descend::All
            }
            SyntaxKind::CodeSpan | SyntaxKind::TermRef => {
                collector.delimiters(&node, &children);
                Descend::None
            }
            SyntaxKind::Link | SyntaxKind::Image => {
                collector.link(&node, &children);
                Descend::Only(SyntaxKind::LinkText)
            }
            SyntaxKind::Escape => {
                collector.escape(&node, &children);
                Descend::None
            }
            _ => Descend::All,
        };
        let next = children.into_iter().filter_map(|child| match child {
            RedElement::Node(child) => Some(child),
            RedElement::Token(_) => None,
        });
        match descend {
            Descend::None => {}
            Descend::All => stack.extend(next.collect::<Vec<_>>().into_iter().rev()),
            Descend::Only(kind) => stack.extend(next.filter(|child| child.kind() == kind)),
        }
    }
    (collector.finish(), references)
}

/// Which child nodes the walk visits next.
enum Descend {
    None,
    All,
    Only(SyntaxKind),
}

struct Collector<'a> {
    text: &'a Rope,
    base: usize,
    out: Vec<Candidate>,
}

impl Collector<'_> {
    /// Records a candidate, unless it is empty or an end would split a
    /// grapheme cluster.
    fn push(
        &mut self,
        range: Range<BufferOffset>,
        kind: FoldKind,
        owner: Option<Range<BufferOffset>>,
    ) {
        if range.start >= range.end || !self.is_safe(range.start) || !self.is_safe(range.end) {
            return;
        }
        let relative = |range: &Range<BufferOffset>| {
            range.start.get().saturating_sub(self.base)..range.end.get().saturating_sub(self.base)
        };
        let candidate = Candidate {
            range: relative(&range),
            kind,
            owner: owner.as_ref().map(relative),
        };
        self.out.push(candidate);
    }

    /// A fold end is safe on a grapheme cluster boundary: that rules out
    /// splitting a character, a `\r\n` pair or a cluster such as a delimiter
    /// followed by a combining mark.
    fn is_safe(&self, offset: BufferOffset) -> bool {
        self.text.is_grapheme_boundary(offset)
    }

    /// Sorts the candidates and drops any that overlap an earlier one.
    fn finish(mut self) -> Vec<Candidate> {
        self.out.sort_by_key(|candidate| candidate.range.start);
        let mut end = 0;
        // The rules never produce overlapping ranges; this keeps the
        // "folds never overlap" invariant even if a future rule does.
        self.out.retain(|candidate| {
            let keep = candidate.range.start >= end;
            if keep {
                end = candidate.range.end;
            }
            keep
        });
        self.out
    }

    /// The type marker, optional fold sign and the whitespace before a custom
    /// title. Touching any part of the header reveals the marker for editing.
    fn callout_header(&mut self, header: &RedNode, children: &[RedElement]) {
        let title_start = children.iter().find_map(|child| match child {
            RedElement::Node(title) if title.kind() == SyntaxKind::InlineContent => {
                Some(title.range().start)
            }
            _ => None,
        });
        let end = title_start.unwrap_or_else(|| header.range().end);
        self.push(
            header.range().start..end,
            FoldKind::BlockMarker,
            Some(header.range()),
        );
    }

    /// Folds direct leading `Whitespace` tokens before the first child node of
    /// `target_kind` (e.g. 1–3 leading spaces before `>` in `  > quote`).
    fn leading_before(
        &mut self,
        children: &[RedElement],
        target_kind: SyntaxKind,
        owner: Option<Range<BufferOffset>>,
    ) {
        let mut ws_start: Option<BufferOffset> = None;
        for child in children {
            match child {
                RedElement::Token(tok) if tok.kind() == TokenKind::Whitespace => {
                    ws_start.get_or_insert(tok.range().start);
                }
                RedElement::Node(node) if node.kind() == SyntaxKind::ContainerPrefix => {
                    ws_start = None;
                }
                RedElement::Node(node) if node.kind() == target_kind => {
                    if let Some(start) = ws_start {
                        self.push(start..node.range().start, FoldKind::BlockMarker, owner);
                    }
                    break;
                }
                _ => break,
            }
        }
    }

    /// The list marker (with any leading spaces after `ContainerPrefix`) and
    /// the task checkbox with the space after each.
    fn list_item(&mut self, item: &RedNode) {
        let Some(parts) = ItemParts::of(item) else {
            return;
        };
        let mut start = parts.marker.start;
        for child in item.children() {
            match child {
                RedElement::Token(tok) if tok.kind() == TokenKind::Whitespace => {
                    if tok.range().end <= parts.marker.start && start == parts.marker.start {
                        start = tok.range().start;
                    }
                }
                RedElement::Node(node) if node.kind() == SyntaxKind::ContainerPrefix => {
                    start = parts.marker.start;
                }
                RedElement::Node(node) if node.kind() == SyntaxKind::ListMarker => break,
                _ => break,
            }
        }
        self.push(start..parts.gap_end, FoldKind::BlockMarker, None);
        if let Some(checkbox) = parts.checkbox {
            self.push(
                checkbox.start..parts.content_start,
                FoldKind::BlockMarker,
                None,
            );
        }
    }

    /// The opening `#` run with its leading spaces and trailing space, plus a
    /// closing `#` run with the space before it. Setext underlines stay visible.
    fn heading(&mut self, heading: &RedNode) {
        let parts = HeadingParts::of(heading);
        let Some(open) = parts.open else {
            return;
        };
        let owner = trimmed_range(heading);
        let mut start = open.start;
        for child in heading.children() {
            match child {
                RedElement::Token(tok) if tok.kind() == TokenKind::Whitespace => {
                    if tok.range().end <= open.start && start == open.start {
                        start = tok.range().start;
                    }
                }
                RedElement::Node(node) if node.kind() == SyntaxKind::ContainerPrefix => {
                    start = open.start;
                }
                RedElement::Node(node) if node.kind() == SyntaxKind::HeadingMarker => break,
                _ => break,
            }
        }
        self.push(
            start..parts.content_start,
            FoldKind::BlockMarker,
            Some(owner.clone()),
        );
        if let Some(close) = parts.close {
            self.push(close, FoldKind::BlockMarker, Some(owner));
        }
    }

    /// The whole opening and closing fence lines of a fenced code block.
    fn fences(&mut self, node: &RedNode, children: &[RedElement]) {
        let owner = trimmed_range(node);
        for (index, child) in children.iter().enumerate() {
            let RedElement::Node(fence) = child else {
                continue;
            };
            let kind = fence.kind();
            if kind != SyntaxKind::OpenFence && kind != SyntaxKind::CloseFence {
                continue;
            }
            let start = index
                .checked_sub(1)
                .and_then(|previous| children.get(previous))
                .and_then(whitespace_token)
                .map_or(fence.range().start, |space| space.start);
            let mut end = fence.range().end;
            for element in children.iter().skip(index + 1) {
                match element {
                    RedElement::Token(token) if token.kind() == TokenKind::Whitespace => {
                        end = token.range().end;
                    }
                    RedElement::Token(token) if token.kind() == TokenKind::LineEnding => {
                        end = token.range().end;
                        break;
                    }
                    RedElement::Node(info)
                        if kind == SyntaxKind::OpenFence
                            && info.kind() == SyntaxKind::InfoString =>
                    {
                        end = info.range().end;
                    }
                    _ => break,
                }
            }
            self.push(start..end, FoldKind::CodeFence, Some(owner.clone()));
        }
    }

    /// The `OpenDelim` and `CloseDelim` children of an inline node.
    fn delimiters(&mut self, node: &RedNode, children: &[RedElement]) {
        let owner = node.range();
        for child in children {
            if let RedElement::Node(delim) = child
                && matches!(delim.kind(), SyntaxKind::OpenDelim | SyntaxKind::CloseDelim)
            {
                self.push(
                    delim.range(),
                    FoldKind::InlineDelimiter,
                    Some(owner.clone()),
                );
            }
        }
    }

    /// Everything of a link or image except the content of its `LinkText`.
    fn link(&mut self, node: &RedNode, children: &[RedElement]) {
        let owner = node.range();
        let Some(text) = children.iter().find_map(|child| match child {
            RedElement::Node(text) if text.kind() == SyntaxKind::LinkText => Some(text),
            _ => None,
        }) else {
            return;
        };
        let inner: Vec<RedElement> = text.children().collect();
        let open = match inner.first() {
            Some(RedElement::Token(token)) if token.kind() == TokenKind::OpenBracket => token,
            _ => return,
        };
        let close = match inner.last() {
            Some(RedElement::Token(token)) if token.kind() == TokenKind::CloseBracket => token,
            _ => return,
        };
        let range = node.range();
        self.push(
            range.start..open.range().end,
            FoldKind::LinkTarget,
            Some(owner.clone()),
        );
        self.push(
            close.range().start..range.end,
            FoldKind::LinkTarget,
            Some(owner),
        );
    }

    /// The backslash of an escape; the escaped character stays.
    fn escape(&mut self, node: &RedNode, children: &[RedElement]) {
        if let Some(RedElement::Token(backslash)) = children.first()
            && backslash.kind() == TokenKind::Backslash
        {
            self.push(backslash.range(), FoldKind::Escape, Some(node.range()));
        }
    }
}

fn whitespace_token(element: &RedElement) -> Option<Range<BufferOffset>> {
    match element {
        RedElement::Token(token) if token.kind() == TokenKind::Whitespace => Some(token.range()),
        _ => None,
    }
}

/// The node's range without its final line ending: a caret on the next line
/// is not in the block.
fn trimmed_range(node: &RedNode) -> Range<BufferOffset> {
    let range = node.range();
    let mut last = node.clone();
    let token: Option<RedToken> = loop {
        match last.children().last() {
            Some(RedElement::Node(child)) => last = child,
            Some(RedElement::Token(token)) => break Some(token),
            None => break None,
        }
    };
    match token {
        Some(token) if token.kind() == TokenKind::LineEnding => {
            range.start..token.range().start.max(range.start)
        }
        _ => range,
    }
}
