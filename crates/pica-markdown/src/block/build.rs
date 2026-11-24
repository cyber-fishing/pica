//! Small helpers for assembling green nodes from source text.

use std::sync::Arc;

use crate::green::{GreenChild, GreenNode, GreenToken, NodeFlags};
use crate::lexer::tokenize;
use crate::syntax_kind::{SyntaxKind, TokenKind};

/// Appends the lexer tokens of `text` to `out`.
pub(crate) fn push_tokens(out: &mut Vec<GreenChild>, text: &str) {
    out.extend(tokenize(text).map(GreenChild::Token));
}

/// Returns the lexer tokens of `text`.
pub(crate) fn tokens(text: &str) -> Vec<GreenChild> {
    tokenize(text).map(GreenChild::Token).collect()
}

/// Builds a node without flags.
pub(crate) fn node(kind: SyntaxKind, children: Vec<GreenChild>) -> Arc<GreenNode> {
    GreenNode::new(kind, NodeFlags::empty(), children)
}

/// Builds a role node wrapping the tokens of `text`.
pub(crate) fn role(kind: SyntaxKind, text: &str) -> GreenChild {
    GreenChild::Node(node(kind, tokens(text)))
}

/// Appends a role node wrapping `text` unless `text` is empty.
pub(crate) fn push_role(out: &mut Vec<GreenChild>, kind: SyntaxKind, text: &str) {
    if !text.is_empty() {
        out.push(role(kind, text));
    }
}

/// Returns the byte-order-mark token.
pub(crate) fn bom_token() -> GreenChild {
    GreenChild::Token(GreenToken::new(
        TokenKind::ByteOrderMark,
        u32::try_from('\u{feff}'.len_utf8()).unwrap_or(3),
    ))
}

/// Returns the index of the first byte of `text` that is not a space or tab.
pub(crate) fn skip_spaces(text: &str, from: usize) -> usize {
    let bytes = text.as_bytes();
    let mut index = from;
    while matches!(bytes.get(index), Some(b' ' | b'\t')) {
        index += 1;
    }
    index
}

/// Returns the end of `text[..to]` with trailing spaces and tabs removed,
/// never moving before `from`.
pub(crate) fn trim_end_spaces(text: &str, from: usize, to: usize) -> usize {
    let bytes = text.as_bytes();
    let mut end = to;
    while end > from && matches!(bytes.get(end - 1), Some(b' ' | b'\t')) {
        end -= 1;
    }
    end
}
