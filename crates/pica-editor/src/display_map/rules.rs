//! The `LiveWysiwyg` fold rules: which syntax of a block can be hidden.
//!
//! Everything here is read from the concrete syntax tree; the text is only
//! consulted to refuse a range that would split a character or a `\r\n`.
//! The walk is iterative, so deeply nested documents cannot overflow the
//! stack.

use std::ops::Range;

use pica_buffer::{BufferOffset, Rope, TextSource};
use pica_markdown::{RedElement, RedNode, RedToken, SyntaxKind, SyntaxTree, TokenKind};

use super::FoldKind;
use super::candidates::Candidate;

/// Returns the fold candidates of one top-level block, sorted by start, with
/// block-relative coordinates.
pub(super) fn block_candidates(
    text: &Rope,
    syntax: &SyntaxTree,
    block: &RedNode,
) -> Vec<Candidate> {
    let mut collector = Collector {
        text,
        base: block.range().start.get(),
        out: Vec::new(),
    };
    let mut stack = vec![block.clone()];
    while let Some(node) = stack.pop() {
        let children: Vec<RedElement> = node.children().collect();
        collector.block_markers(&children);
        let descend = match node.kind() {
            // Shown as source in this version.
            SyntaxKind::Table
            | SyntaxKind::MathBlock
            | SyntaxKind::HtmlBlock
            | SyntaxKind::Frontmatter
            | SyntaxKind::LinkReferenceDefinition
            | SyntaxKind::ThematicBreak
            | SyntaxKind::InlineMath
            | SyntaxKind::FootnoteRef
            | SyntaxKind::InlineHtml
            | SyntaxKind::Autolink
            | SyntaxKind::CharacterReference => Descend::None,
            SyntaxKind::ContainerPrefix | SyntaxKind::QuoteMarker => {
                collector.push(node.range(), FoldKind::BlockMarker, None);
                Descend::None
            }
            SyntaxKind::Heading => {
                collector.heading(&node, &children);
                Descend::All
            }
            SyntaxKind::FencedCodeBlock => {
                collector.fences(&node, &children);
                Descend::All
            }
            SyntaxKind::InlineContent => {
                // The resolved inline tree replaces the unresolved tokens.
                let resolved = syntax.inline(text, &node);
                stack.extend(resolved.child_nodes().collect::<Vec<_>>().into_iter().rev());
                Descend::None
            }
            SyntaxKind::Emphasis
            | SyntaxKind::Strong
            | SyntaxKind::Strikethrough
            | SyntaxKind::Superscript
            | SyntaxKind::Subscript => {
                collector.delimiters(&node, &children);
                Descend::All
            }
            SyntaxKind::CodeSpan => {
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
    collector.finish()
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
    /// Records a candidate, unless it is empty or would split a character or
    /// a `\r\n` pair.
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

    fn is_safe(&self, offset: BufferOffset) -> bool {
        let before = offset.saturating_sub(1);
        if !self.text.is_char_boundary(offset) {
            return false;
        }
        // A `\r\n` pair is split when `\r` ends before `offset` and `\n`
        // starts at it.
        let splits_crlf = offset.get() > 0
            && offset.get() < self.text.len()
            && self.text.is_char_boundary(before)
            && self.text.is_char_boundary(offset + 1)
            && self.text.slice(before..offset + 1) == "\r\n";
        !splits_crlf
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

    /// List markers and task checkboxes with the space after them.
    fn block_markers(&mut self, children: &[RedElement]) {
        for (index, child) in children.iter().enumerate() {
            let RedElement::Node(node) = child else {
                continue;
            };
            let kind = node.kind();
            if kind != SyntaxKind::ListMarker && kind != SyntaxKind::TaskCheckbox {
                continue;
            }
            let range = node.range();
            let end = children
                .get(index + 1)
                .and_then(leading_space)
                .map_or(range.end, |space| space.end);
            self.push(range.start..end, FoldKind::BlockMarker, None);
        }
    }

    /// The opening `#` run with its space and a closing `#` run with the
    /// space before it. Setext underlines stay visible.
    fn heading(&mut self, node: &RedNode, children: &[RedElement]) {
        let owner = trimmed_range(node);
        let mut opened = false;
        for (index, child) in children.iter().enumerate() {
            let RedElement::Node(marker) = child else {
                continue;
            };
            if marker.kind() != SyntaxKind::HeadingMarker || !is_hash_run(marker) {
                continue;
            }
            let range = marker.range();
            if opened {
                let start = index
                    .checked_sub(1)
                    .and_then(|previous| children.get(previous))
                    .and_then(whitespace_token)
                    .map_or(range.start, |space| space.start);
                self.push(start..range.end, FoldKind::BlockMarker, Some(owner.clone()));
            } else {
                opened = true;
                let end = children
                    .get(index + 1)
                    .and_then(whitespace_token)
                    .map_or(range.end, |space| space.end);
                self.push(range.start..end, FoldKind::BlockMarker, Some(owner.clone()));
            }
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

/// Returns `true` when the first token of an ATX heading marker is a `#` run
/// (a setext underline is made of `=` or `-`).
fn is_hash_run(marker: &RedNode) -> bool {
    matches!(
        marker.children().next(),
        Some(RedElement::Token(token)) if token.kind() == TokenKind::HashRun
    )
}

fn whitespace_token(element: &RedElement) -> Option<Range<BufferOffset>> {
    match element {
        RedElement::Token(token) if token.kind() == TokenKind::Whitespace => Some(token.range()),
        _ => None,
    }
}

/// The whitespace that directly follows a marker: either the next token, or
/// the first token of the next node (a task checkbox's space belongs to the
/// paragraph after it).
fn leading_space(element: &RedElement) -> Option<Range<BufferOffset>> {
    match element {
        RedElement::Token(_) => whitespace_token(element),
        RedElement::Node(node) => node.children().next().as_ref().and_then(whitespace_token),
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
