//! The text that starts every continuation line of a block.
//!
//! A line inside nested containers begins with a quote marker, list item
//! indentation or footnote indentation for each container, outermost first.
//! The prefix is rebuilt from the container nodes of the CST: their marker
//! nodes and the `ContainerPrefix` nodes that record how the line they start
//! was prefixed.

use pica_buffer::TextSource;

use crate::cst::{child_of_kind, text_without_prefixes};
use crate::red::{RedElement, RedNode};
use crate::syntax_kind::{SyntaxKind, TokenKind};

/// The indentation of a footnote definition's continuation lines.
const FOOTNOTE_INDENT: &str = "    ";

/// Returns the prefix a line needs to continue `block` inside its
/// containers; empty for a top-level block.
pub(super) fn continuation_prefix<S: TextSource + ?Sized>(source: &S, block: &RedNode) -> String {
    let mut containers: Vec<RedNode> = block.ancestors().skip(1).collect();
    containers.reverse();
    let mut prefix = String::new();
    for container in &containers {
        let own_kind = match container.kind() {
            SyntaxKind::BlockQuote | SyntaxKind::Callout => SyntaxKind::QuoteMarker,
            SyntaxKind::ListItem => SyntaxKind::ListMarker,
            SyntaxKind::FootnoteDefinition => SyntaxKind::FootnoteMarker,
            _ => continue,
        };
        let Some(marker) = child_of_kind(container, own_kind) else {
            continue;
        };
        let (lead, records_line) = leading_text(source, container, own_kind);
        // A container that starts a line records the whole line prefix in
        // its `ContainerPrefix`; one that shares the line with its parent's
        // marker continues the parent's prefix.
        let base = if records_line { lead } else { prefix + &lead };
        prefix = match container.kind() {
            SyntaxKind::FootnoteDefinition => base + FOOTNOTE_INDENT,
            SyntaxKind::ListItem => {
                let width = list_item_width(source, container, &marker, visual_width(&base));
                base + &" ".repeat(width)
            }
            _ => {
                let mut marker_text = text_without_prefixes(source, &marker);
                if !marker_text.ends_with(char::is_whitespace) {
                    marker_text.push(' ');
                }
                base + &marker_text
            }
        };
    }
    prefix
}

/// The text of the nodes and indentation that precede `marker_kind` in
/// `container`, and whether one of them is a `ContainerPrefix`.
fn leading_text<S: TextSource + ?Sized>(
    source: &S,
    container: &RedNode,
    marker_kind: SyntaxKind,
) -> (String, bool) {
    let mut text = String::new();
    let mut records_line = false;
    for element in container.children() {
        match element {
            RedElement::Node(node) if node.kind() == marker_kind => break,
            RedElement::Node(node) if node.kind() == SyntaxKind::ContainerPrefix => {
                records_line = true;
                text.push_str(&text_without_prefixes(source, &node));
            }
            RedElement::Token(token) if token.kind() == TokenKind::Whitespace => {
                text.push_str(&source.slice(token.range()));
            }
            _ => {}
        }
    }
    (text, records_line)
}

/// The number of columns a list item's content is indented by, counted from
/// the end of `base` (whose width is `start`): the marker and the spaces
/// after it, or one space when the item's content starts on the next line or
/// would be an indented code block.
fn list_item_width<S: TextSource + ?Sized>(
    source: &S,
    item: &RedNode,
    marker: &RedNode,
    start: usize,
) -> usize {
    let marker_width = text_without_prefixes(source, marker).chars().count();
    let mut after = item
        .children()
        .skip_while(|element| !matches!(element, RedElement::Node(node) if node == marker))
        .skip(1);
    let spaces = match after.next() {
        Some(RedElement::Token(token)) if token.kind() == TokenKind::Whitespace => {
            Some(source.slice(token.range()).into_owned())
        }
        _ => None,
    };
    let after_marker = start + marker_width;
    let end = spaces.map_or(after_marker + 1, |spaces| {
        let mut column = after_marker;
        for c in spaces.chars() {
            column = if c == '\t' {
                (column / 4 + 1) * 4
            } else {
                column + 1
            };
        }
        if column - after_marker > 4 {
            after_marker + 1
        } else {
            column
        }
    });
    end - start
}

/// The column after `text`, with tab stops every four columns.
fn visual_width(text: &str) -> usize {
    text.chars().fold(0, |column, c| {
        if c == '\t' {
            (column / 4 + 1) * 4
        } else {
            column + 1
        }
    })
}
