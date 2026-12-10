//! Read-only helpers for consumers that walk the CST (HTML renderer,
//! outline, export); no parsing logic.

mod code;
mod link;
mod table;

pub use code::{code_block_text, fenced_code_language};
pub use link::{LinkTarget, link_target};
pub use table::{ColumnAlignment, table_delimiters};

use pica_buffer::{LineEnding, TextSource};

use crate::red::{RedElement, RedNode, RedToken};
use crate::syntax_kind::{SyntaxKind, TokenKind};

/// Returns the first child node of `kind`.
pub fn child_of_kind(node: &RedNode, kind: SyntaxKind) -> Option<RedNode> {
    node.child_nodes().find(|child| child.kind() == kind)
}

/// Returns the text of a token.
pub fn token_text(source: &(impl TextSource + ?Sized), token: &RedToken) -> String {
    source.slice(token.range()).into_owned()
}

/// Returns `true` when `node` has a direct child token of `kind`.
pub fn has_token(node: &RedNode, kind: TokenKind) -> bool {
    node.children()
        .any(|child| matches!(child, RedElement::Token(token) if token.kind() == kind))
}

/// Returns the first direct child token of `node`.
pub fn first_token(node: &RedNode) -> Option<RedToken> {
    node.children().find_map(|child| match child {
        RedElement::Token(token) => Some(token),
        RedElement::Node(_) => None,
    })
}

/// Collects the text of the leaves of `node` in order, leaving out whole
/// subtrees for which `skip` returns `true`. Line endings are kept as
/// written. The walk uses an explicit stack, so deep trees cannot overflow
/// the call stack.
pub fn collect_text(
    source: &(impl TextSource + ?Sized),
    node: &RedNode,
    skip: impl Fn(SyntaxKind) -> bool,
) -> String {
    let mut text = String::new();
    let mut stack = vec![node.children().collect::<Vec<_>>().into_iter()];
    while let Some(level) = stack.last_mut() {
        match level.next() {
            None => {
                stack.pop();
            }
            Some(RedElement::Token(token)) => text.push_str(&source.slice(token.range())),
            Some(RedElement::Node(child)) if skip(child.kind()) => {}
            Some(RedElement::Node(child)) => {
                stack.push(child.children().collect::<Vec<_>>().into_iter());
            }
        }
    }
    text
}

/// The text of `node` without the container prefixes that the block parser
/// keeps between the lines of a block.
pub fn text_without_prefixes(source: &(impl TextSource + ?Sized), node: &RedNode) -> String {
    collect_text(source, node, |kind| kind == SyntaxKind::ContainerPrefix)
}

/// The source spelling of the ID inside a footnote definition, reference, or
/// marker, excluding brackets and container prefixes.
#[must_use]
pub fn footnote_id(source: &(impl TextSource + ?Sized), node: &RedNode) -> Option<String> {
    let marker = if node.kind() == SyntaxKind::FootnoteMarker {
        node.clone()
    } else {
        child_of_kind(node, SyntaxKind::FootnoteMarker)?
    };
    let id = child_of_kind(&marker, SyntaxKind::FootnoteId)?;
    Some(text_without_prefixes(source, &id))
}

/// Parsed components of an explicit inline glossary reference
/// (`[[term:Term]]` or `[[term:Term|Display]]`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TermRefParts {
    /// Canonical term name referenced inside `[[term:...]]`.
    pub term: String,
    /// Visible display text (the text after `|`, or the term itself).
    pub display: String,
    /// Whether an explicit `|Display` override was written.
    pub has_custom_display: bool,
}

/// Extracts the canonical term and display text from a [`SyntaxKind::TermRef`] node.
#[must_use]
pub fn term_ref_parts(source: &(impl TextSource + ?Sized), node: &RedNode) -> Option<TermRefParts> {
    if node.kind() != SyntaxKind::TermRef {
        return None;
    }
    let raw = text_without_prefixes(source, node);
    let inner = raw.strip_prefix("[[term:")?.strip_suffix("]]")?;
    if let Some((term, display)) = inner.split_once('|') {
        let term = term.trim();
        let display = display.trim();
        if term.is_empty() || display.is_empty() {
            return None;
        }
        Some(TermRefParts {
            term: term.to_owned(),
            display: display.to_owned(),
            has_custom_display: true,
        })
    } else {
        let term = inner.trim();
        if term.is_empty() {
            return None;
        }
        Some(TermRefParts {
            term: term.to_owned(),
            display: term.to_owned(),
            has_custom_display: false,
        })
    }
}

/// One piece of a run of inline elements: the text of a token, or a node
/// the consumer renders itself.
pub enum InlinePiece<'a> {
    /// The text of a token. A single space before a soft break is already
    /// removed.
    Text(String),
    /// A node element.
    Node(&'a RedNode),
}

/// Reads a run of sibling inline elements. A token yields its text, except
/// that the single space that precedes a soft break is dropped (it is part of
/// the line break, not of the text); a node is handed back as it is.
pub fn inline_pieces<'a>(
    source: &(impl TextSource + ?Sized),
    children: &'a [RedElement],
) -> Vec<InlinePiece<'a>> {
    children
        .iter()
        .enumerate()
        .map(|(index, child)| match child {
            RedElement::Token(token) => {
                let mut text = source.slice(token.range()).into_owned();
                let before_soft_break = matches!(
                    children.get(index + 1),
                    Some(RedElement::Node(next)) if next.kind() == SyntaxKind::SoftBreak
                );
                if before_soft_break
                    && token.kind() == TokenKind::Whitespace
                    && let Some(trimmed) = text.strip_suffix(' ')
                {
                    text.truncate(trimmed.len());
                }
                InlinePiece::Text(text)
            }
            RedElement::Node(node) => InlinePiece::Node(node),
        })
        .collect()
}

/// The literal text of a code span: line endings (`\r\n` counts as one)
/// become spaces, and one space is stripped from both ends when both exist
/// and the content is not only spaces (CommonMark §6.1). With `table_cell`,
/// `\|` stands for `|` first (GFM §4.10).
pub fn code_span_text(
    source: &(impl TextSource + ?Sized),
    node: &RedNode,
    table_cell: bool,
) -> String {
    let raw = collect_text(source, node, |kind| {
        matches!(
            kind,
            SyntaxKind::OpenDelim | SyntaxKind::CloseDelim | SyntaxKind::ContainerPrefix
        )
    });
    let mut text = raw.replace("\r\n", " ").replace(['\r', '\n'], " ");
    if table_cell {
        text = text.replace("\\|", "|");
    }
    let padded = text.len() > 2
        && text.starts_with(' ')
        && text.ends_with(' ')
        && text.chars().any(|c| c != ' ');
    if padded {
        text.get(1..text.len() - 1).unwrap_or_default().to_owned()
    } else {
        text
    }
}

/// Returns `text` with every line ending (`\r\n`, lone `\r`) normalised to
/// `\n`.
#[must_use]
pub fn normalize_newlines(text: &str) -> String {
    LineEnding::Lf.normalize(text)
}

/// Removes the first and last character: the brackets or quotes around a
/// label or title.
#[must_use]
pub fn strip_outer(text: &str) -> &str {
    let mut chars = text.chars();
    chars.next();
    chars.next_back();
    chars.as_str()
}
