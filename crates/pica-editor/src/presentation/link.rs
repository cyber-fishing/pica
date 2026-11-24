//! Resolving where links, images and autolinks point.

use pica_buffer::Rope;
use pica_markdown::{RedElement, RedNode, SyntaxKind, SyntaxTree, TokenKind};

use super::text::{node_text, tokens_text, unescape};
use super::types::LinkTarget;

/// The target of a `Link`, `Image` or `Autolink` node.
pub(super) fn link_target(text: &Rope, syntax: &SyntaxTree, node: &RedNode) -> LinkTarget {
    let destination = if node.kind() == SyntaxKind::Autolink {
        autolink_destination(text, node)
    } else {
        link_destination(text, syntax, node)
    };
    LinkTarget {
        destination,
        node: node.range(),
    }
}

/// The destination of an inline link or image, or the destination of the
/// definition a reference link or image points to; empty when there is none.
fn link_destination(text: &Rope, syntax: &SyntaxTree, node: &RedNode) -> String {
    let child = |kind| node.child_nodes().find(|child| child.kind() == kind);
    let inline = node.children().any(
        |element| matches!(element, RedElement::Token(token) if token.kind() == TokenKind::OpenParen),
    );
    if inline {
        let raw = child(SyntaxKind::Destination)
            .map(|destination| node_text(text, &destination))
            .unwrap_or_default();
        let inner = raw.strip_prefix('<').map_or(raw.as_str(), |inner| {
            inner.strip_suffix('>').unwrap_or(inner)
        });
        return unescape(inner);
    }
    let bracketed = |raw: &str| {
        raw.strip_prefix('[')
            .and_then(|raw| raw.strip_suffix(']'))
            .map(str::to_owned)
    };
    let explicit = child(SyntaxKind::RefLabel)
        .and_then(|label| bracketed(&node_text(text, &label)))
        .filter(|label| !label.is_empty());
    let label = explicit.or_else(|| {
        child(SyntaxKind::LinkText).and_then(|content| bracketed(&node_text(text, &content)))
    });
    label
        .and_then(|label| {
            syntax
                .references()
                .link(&label)
                .map(|d| unescape(&d.destination))
        })
        .unwrap_or_default()
}

/// The destination of an autolink: `<...>` and extended autolinks, with
/// `mailto:` and `http://` added where the text has no scheme.
fn autolink_destination(text: &Rope, node: &RedNode) -> String {
    let tokens = node.descendant_tokens();
    let raw = tokens_text(text, &tokens);
    match raw.strip_prefix('<') {
        Some(inner) => {
            let inner = inner.strip_suffix('>').unwrap_or(inner);
            if inner.contains(':') {
                inner.to_owned()
            } else {
                format!("mailto:{inner}")
            }
        }
        None if raw
            .get(..4)
            .is_some_and(|head| head.eq_ignore_ascii_case("www.")) =>
        {
            format!("http://{raw}")
        }
        None if raw.contains("://") => raw,
        None => format!("mailto:{raw}"),
    }
}
