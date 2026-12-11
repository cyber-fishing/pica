//! The `LiveWysiwyg` fold rules: which syntax of a block can be hidden.
//!
//! Everything here is read from the concrete syntax tree; the text is only
//! consulted to refuse a range that would split a grapheme cluster.
//! The walk is iterative, so deeply nested documents cannot overflow the
//! stack.

use std::ops::Range;

use pica_buffer::{BufferOffset, Rope, TextSource};
use pica_markdown::cst::text_without_prefixes;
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
            | SyntaxKind::Frontmatter
            | SyntaxKind::InlineMath
            | SyntaxKind::FootnoteRef
            | SyntaxKind::Autolink
            | SyntaxKind::CharacterReference => Descend::None,
            SyntaxKind::LinkReferenceDefinition => {
                collector.fold_block_content(&node, FoldKind::BlockMarker);
                Descend::None
            }
            SyntaxKind::HtmlBlock => {
                if collector.is_html_comment_block(&node) {
                    collector.fold_block_content(&node, FoldKind::BlockMarker);
                }
                Descend::None
            }
            SyntaxKind::InlineHtml => {
                collector.inline_html(&node);
                Descend::None
            }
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
            SyntaxKind::FootnoteDefinition => {
                collector.footnote_definition(&node, &children);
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
            SyntaxKind::IndentedCodeBlock => {
                collector.indented_code(&node, &children);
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

    /// Folds the entire non-container-prefix content of `node` (up to its
    /// trimmed end) with `owner = Some(trimmed_range(node))`, while keeping any
    /// nested `ContainerPrefix` permanently folded (`owner = None`).
    fn fold_block_content(&mut self, node: &RedNode, kind: FoldKind) {
        let owner = trimmed_range(node);
        if owner.start >= owner.end {
            return;
        }
        self.fold_around_prefixes(node, owner.clone(), kind, owner);
    }

    /// Returns `true` when an `HtmlBlock` consists solely of an HTML comment
    /// (`<!-- ... -->`, `<!-->`, or `<!--->`).
    fn is_html_comment_block(&self, node: &RedNode) -> bool {
        let raw = text_without_prefixes(self.text, node);
        let trimmed = raw.trim();
        trimmed.starts_with("<!--")
            && (trimmed.ends_with("-->") || trimmed == "<!-->" || trimmed == "<!--->")
    }

    /// Folds an inline HTML comment (`<!-- ... -->`) in Live (unrevealed) and
    /// Reading modes; non-comment inline HTML tags stay untouched here.
    fn inline_html(&mut self, node: &RedNode) {
        let raw = text_without_prefixes(self.text, node);
        if !raw.starts_with("<!--") {
            return;
        }
        let owner = node.range();
        self.fold_around_prefixes(node, owner.clone(), FoldKind::InlineDelimiter, owner);
    }

    /// Folds `span` using `kind` and `Some(owner)`, splitting around any
    /// nested `ContainerPrefix` nodes inside `node` so container markers stay
    /// permanently folded (`owner = None`).
    fn fold_around_prefixes(
        &mut self,
        node: &RedNode,
        span: Range<BufferOffset>,
        kind: FoldKind,
        owner: Range<BufferOffset>,
    ) {
        let mut prefixes: Vec<Range<BufferOffset>> = Vec::new();
        let mut stack = vec![node.clone()];
        while let Some(current) = stack.pop() {
            for child in current.child_nodes() {
                if child.kind() == SyntaxKind::ContainerPrefix {
                    prefixes.push(child.range());
                } else {
                    stack.push(child);
                }
            }
        }
        prefixes.sort_by_key(|r| r.start);
        let mut cursor = span.start;
        for prefix in prefixes {
            if prefix.end <= span.start || prefix.start >= span.end {
                continue;
            }
            let p_start = prefix.start.max(span.start);
            let p_end = prefix.end.min(span.end);
            if cursor < p_start {
                self.push(cursor..p_start, kind, Some(owner.clone()));
            }
            self.push(p_start..p_end, FoldKind::BlockMarker, None);
            cursor = p_end;
        }
        if cursor < span.end {
            self.push(cursor..span.end, kind, Some(owner));
        }
    }

    /// The `[^id]:` marker (with any leading spaces after `ContainerPrefix` and
    /// separating whitespace) of a footnote definition.
    fn footnote_definition(&mut self, node: &RedNode, children: &[RedElement]) {
        let Some(marker_idx) = children.iter().position(
            |child| matches!(child, RedElement::Node(n) if n.kind() == SyntaxKind::FootnoteMarker),
        ) else {
            return;
        };
        let marker_range = children[marker_idx].range();
        let mut start = marker_range.start;
        for child in &children[..marker_idx] {
            match child {
                RedElement::Token(tok) if tok.kind() == TokenKind::Whitespace => {
                    if start == marker_range.start {
                        start = tok.range().start;
                    }
                }
                _ => start = marker_range.start,
            }
        }
        let mut end = marker_range.end;
        if let Some(RedElement::Token(tok)) = children.get(marker_idx + 1)
            && tok.kind() == TokenKind::Whitespace
        {
            end = tok.range().end;
        }
        let owner_end = children
            .get(marker_idx + 1..)
            .and_then(|rest| {
                rest.iter().find_map(|child| match child {
                    RedElement::Token(tok) if tok.kind() == TokenKind::Whitespace => None,
                    RedElement::Token(tok) if tok.kind() == TokenKind::LineEnding => Some(end),
                    RedElement::Node(first_block) => Some(trimmed_range(first_block).end),
                    _ => Some(end),
                })
            })
            .unwrap_or_else(|| trimmed_range(node).end);
        let owner = start..owner_end.max(end);
        self.push(start..end, FoldKind::BlockMarker, Some(owner));
    }

    /// The opening `#` run with its leading spaces and trailing space, plus a
    /// closing `#` run with the space before it, or a setext underline line
    /// (`===` / `---`, including the line ending before it).
    fn heading(&mut self, heading: &RedNode) {
        let parts = HeadingParts::of(heading);
        let owner = trimmed_range(heading);
        if let Some(open) = parts.open {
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
            return;
        }
        let Some(underline) = parts.underline else {
            return;
        };
        let children: Vec<RedElement> = heading.children().collect();
        let Some(marker_idx) = children.iter().position(|child| {
            matches!(
                child,
                RedElement::Node(node)
                    if node.kind() == SyntaxKind::HeadingMarker && node.range() == underline
            )
        }) else {
            return;
        };
        let mut fold_start = underline.start;
        let mut prefix_range: Option<Range<BufferOffset>> = None;
        for child in children[..marker_idx].iter().rev() {
            match child {
                RedElement::Token(tok) if tok.kind() == TokenKind::Whitespace => {
                    fold_start = tok.range().start;
                }
                RedElement::Node(node) if node.kind() == SyntaxKind::ContainerPrefix => {
                    prefix_range = Some(node.range());
                    fold_start = node.range().start;
                }
                RedElement::Token(tok) if tok.kind() == TokenKind::LineEnding => {
                    fold_start = tok.range().start;
                    break;
                }
                _ => break,
            }
        }
        let mut fold_end = underline.end;
        for child in &children[marker_idx + 1..] {
            match child {
                RedElement::Token(tok) if tok.kind() == TokenKind::Whitespace => {
                    fold_end = tok.range().end;
                }
                _ => break,
            }
        }
        if let Some(prefix) = prefix_range {
            if fold_start < prefix.start {
                self.push(
                    fold_start..prefix.start,
                    FoldKind::BlockMarker,
                    Some(owner.clone()),
                );
            }
            if prefix.end < fold_end {
                self.push(prefix.end..fold_end, FoldKind::BlockMarker, Some(owner));
            }
        } else {
            self.push(fold_start..fold_end, FoldKind::BlockMarker, Some(owner));
        }
    }

    /// The 4 columns of leading indentation on each line of an indented code
    /// block, keeping any nested `ContainerPrefix` permanently folded.
    fn indented_code(&mut self, node: &RedNode, children: &[RedElement]) {
        let owner = trimmed_range(node);
        let mut at_line_start = true;
        for child in children {
            match child {
                RedElement::Node(prefix) if prefix.kind() == SyntaxKind::ContainerPrefix => {
                    at_line_start = true;
                }
                RedElement::Token(tok) if tok.kind() == TokenKind::LineEnding => {
                    at_line_start = true;
                }
                RedElement::Token(tok) if at_line_start && tok.kind() == TokenKind::Whitespace => {
                    let slice = self.text.slice(tok.range());
                    let mut cols = 0_usize;
                    let mut fold_bytes = 0_usize;
                    for byte in slice.bytes() {
                        if byte == b' ' {
                            if cols < 4 {
                                cols += 1;
                                fold_bytes += 1;
                            } else {
                                break;
                            }
                        } else if byte == b'\t' {
                            let width = 4 - (cols % 4);
                            if cols + width <= 4 {
                                cols += width;
                                fold_bytes += 1;
                            } else {
                                break;
                            }
                        } else {
                            break;
                        }
                    }
                    if fold_bytes > 0 {
                        let start = tok.range().start;
                        self.push(
                            start..(start + fold_bytes),
                            FoldKind::CodeFence,
                            Some(owner.clone()),
                        );
                    }
                    at_line_start = false;
                }
                _ => {
                    at_line_start = false;
                }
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
