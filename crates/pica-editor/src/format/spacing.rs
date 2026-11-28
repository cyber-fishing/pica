//! Spacing after block markers and before line ends.

use pica_buffer::TextSource;
use pica_markdown::{RedElement, RedNode, SyntaxKind, TokenKind};

use super::sink::Sink;

/// Single space after an ATX opening marker and before its closing marker;
/// trailing whitespace of every heading line goes. A `#Title` without a
/// space is a paragraph (CommonMark) and never reaches this function.
pub(super) fn heading(sink: &mut Sink<'_>, heading: &RedNode) {
    let children: Vec<RedElement> = heading.children().collect();
    for (index, element) in children.iter().enumerate() {
        if let RedElement::Token(token) = element
            && token.kind() == TokenKind::Whitespace
            && ends_line(children.get(index + 1))
        {
            sink.trim_end(token.range());
        }
    }
    let Some(open) = children.iter().position(is_atx_marker) else {
        return;
    };
    let after_open = children.get(open + 1..).unwrap_or_default();
    if let [RedElement::Token(gap), RedElement::Node(content), rest @ ..] = after_open
        && content.kind() == SyntaxKind::InlineContent
    {
        single_space(sink, gap);
        if let [RedElement::Token(gap), RedElement::Node(closing), ..] = rest
            && is_atx_marker(&RedElement::Node(closing.clone()))
        {
            single_space(sink, gap);
        }
    }
}

/// A single space between a list marker and its content, and between a task
/// checkbox and its text. An empty item loses the whitespace after its
/// marker. A lone space, a tab or indented code (the item starts with a
/// block, not text) is left alone.
pub(super) fn list_item(sink: &mut Sink<'_>, item: &RedNode) {
    let children: Vec<RedElement> = item.children().collect();
    let marker = children.iter().position(
        |child| matches!(child, RedElement::Node(node) if node.kind() == SyntaxKind::ListMarker),
    );
    if let Some(after) = marker.and_then(|index| children.get(index + 1..))
        && let [RedElement::Token(gap), next, ..] = after
    {
        match next {
            RedElement::Token(token) if token.kind() == TokenKind::LineEnding => {
                sink.trim_end(gap.range());
            }
            RedElement::Node(node) if node.kind() != SyntaxKind::IndentedCodeBlock => {
                single_space(sink, gap);
            }
            _ => {}
        }
    }
    for pair in children.windows(2) {
        if let [RedElement::Node(checkbox), RedElement::Node(text)] = pair
            && checkbox.kind() == SyntaxKind::TaskCheckbox
            && let Some(RedElement::Token(gap)) = text.children().next()
            && gap.kind() == TokenKind::Whitespace
        {
            single_space(sink, &gap);
        }
    }
}

fn is_atx_marker(element: &RedElement) -> bool {
    matches!(element, RedElement::Node(node)
        if node.kind() == SyntaxKind::HeadingMarker
            && node.descendant_tokens().first().is_some_and(|t| t.kind() == TokenKind::HashRun))
}

/// Whether `next` is a line ending (a soft break counts) or the end of the
/// node.
pub(super) fn ends_line(next: Option<&RedElement>) -> bool {
    match next {
        None => true,
        Some(RedElement::Token(token)) => token.kind() == TokenKind::LineEnding,
        Some(RedElement::Node(node)) => node.kind() == SyntaxKind::SoftBreak,
    }
}

/// Collapses a run of two or more spaces to one; anything else (a tab, a
/// single space, other Unicode whitespace) stays.
fn single_space(sink: &mut Sink<'_>, gap: &pica_markdown::RedToken) {
    let range = gap.range();
    let text = sink.text().slice(range.clone());
    if text.len() > 1 && text.bytes().all(|byte| byte == b' ') {
        sink.replace(range, " ");
    }
}
