//! Reading the text of CST nodes.

use pica_buffer::{Rope, TextSource};
use pica_markdown::{RedNode, RedToken, SyntaxKind};

/// The text of `node` without the container prefixes inside it: the value a
/// reader of the node sees, not the line decoration of its enclosing blocks.
pub(super) fn node_text(text: &Rope, node: &RedNode) -> String {
    let mut out = String::new();
    for token in node.descendant_tokens() {
        if !in_container_prefix(&token) {
            out.push_str(&text.slice(token.range()));
        }
    }
    out
}

/// The text of `tokens`, which must be tokens of one tree.
pub(super) fn tokens_text(text: &Rope, tokens: &[RedToken]) -> String {
    let mut out = String::new();
    for token in tokens {
        out.push_str(&text.slice(token.range()));
    }
    out
}

fn in_container_prefix(token: &RedToken) -> bool {
    token
        .parent()
        .ancestors()
        .any(|node| node.kind() == SyntaxKind::ContainerPrefix)
}

/// Removes the backslash of every backslash escape (a backslash before ASCII
/// punctuation), as CommonMark does for destinations and titles.
pub(super) fn unescape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\'
            && let Some(next) = chars.next_if(char::is_ascii_punctuation)
        {
            out.push(next);
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::unescape;

    #[test]
    fn unescape_drops_backslashes_before_punctuation_only() {
        assert_eq!(unescape(r"a\*b\\c\d\"), r"a*b\c\d\");
        assert_eq!(unescape("中\\)文"), "中)文");
    }
}
