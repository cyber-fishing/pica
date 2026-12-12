//! The document outline and heading slugs (docs §5.2).
//!
//! One slug rule serves the outline, in-document `#anchor` links, the MCP
//! `section_slug` and the export anchors, so they always agree.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use pica_buffer::{BufferOffset, TextSource};
use unicode_properties::{GeneralCategoryGroup, UnicodeGeneralCategory};

use crate::cst::{
    InlinePiece, child_of_kind, code_span_text, first_token, inline_pieces, text_without_prefixes,
};
use crate::inline::decode_reference;
use crate::red::{RedElement, RedNode};
use crate::syntax_kind::{SyntaxKind, TokenKind};
use crate::tree::SyntaxTree;

/// The slug of a heading whose title yields no letters or digits.
const EMPTY_SLUG: &str = "section";

/// One top-level heading of a document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutlineItem {
    /// The heading level, `1` to `6`.
    pub level: u8,
    /// The whole heading node, including markers and line ending.
    pub range: Range<BufferOffset>,
    /// The inline content of the heading (empty for an empty heading, then
    /// positioned right after the opening marker).
    pub title_range: Range<BufferOffset>,
    /// The plain text of the title: markup removed, escapes and character
    /// references decoded.
    pub title: String,
    /// The anchor, unique within the document.
    pub slug: String,
}

/// Returns the top-level headings of the document in document order.
#[must_use]
pub fn outline(tree: &SyntaxTree, source: &(impl TextSource + ?Sized)) -> Vec<OutlineItem> {
    let mut items = Vec::new();
    let mut used: HashSet<String> = HashSet::new();
    let mut counters: HashMap<String, u32> = HashMap::new();
    for (index, (kind, _)) in tree.top_level_spans_from(0).enumerate() {
        if kind != SyntaxKind::Heading {
            continue;
        }
        let Some(heading) = tree.top_level_block(index) else {
            continue;
        };
        let marker = child_of_kind(&heading, SyntaxKind::HeadingMarker);
        let content = child_of_kind(&heading, SyntaxKind::InlineContent);
        let title = content
            .as_ref()
            .map(|content| {
                let resolved = tree.inline(source, content);
                let mut text = String::new();
                plain_text(source, &resolved, &mut text, ' ');
                text.trim().to_owned()
            })
            .unwrap_or_default();
        let after_marker = marker
            .as_ref()
            .map_or(heading.range().start, |m| m.range().end);
        items.push(OutlineItem {
            level: marker.as_ref().map_or(1, level_of),
            range: heading.range(),
            title_range: content
                .as_ref()
                .map_or(after_marker..after_marker, RedNode::range),
            slug: unique_slug(&slugify(&title), &mut used, &mut counters),
            title,
        });
    }
    items
}

/// The level of a heading from its first marker: the number of `#`, `1` for
/// a `=` underline and `2` for a `-` underline.
fn level_of(marker: &RedNode) -> u8 {
    match first_token(marker) {
        Some(token) if token.kind() == TokenKind::HashRun => {
            let range = token.range();
            u8::try_from(range.end.get() - range.start.get()).map_or(6, |hashes| hashes.min(6))
        }
        Some(token) if token.kind() == TokenKind::EqualsRun => 1,
        _ => 2,
    }
}

/// Makes `base` unique among the slugs already used: later duplicates get
/// `-1`, `-2`, ... appended.
fn unique_slug(
    base: &str,
    used: &mut HashSet<String>,
    counters: &mut HashMap<String, u32>,
) -> String {
    let base = if base.is_empty() { EMPTY_SLUG } else { base };
    let mut slug = base.to_owned();
    if used.contains(&slug) {
        let counter = counters.entry(base.to_owned()).or_insert(0);
        loop {
            *counter += 1;
            slug = format!("{base}-{counter}");
            if !used.contains(&slug) {
                break;
            }
        }
    }
    used.insert(slug.clone());
    slug
}

/// Turns a heading title into an anchor: Unicode lower case; letters, digits
/// and combining marks of any script (CJK stays as it is), `-` and `_` are
/// kept; every run of whitespace becomes one `-`; everything else (including
/// emoji and punctuation) is dropped; leading and trailing `-` are removed.
#[must_use]
pub fn slugify(title: &str) -> String {
    let mut slug = String::with_capacity(title.len());
    let mut pending_space = false;
    for c in title.chars().flat_map(char::to_lowercase) {
        if c.is_whitespace() {
            pending_space = true;
            continue;
        }
        let keep = c == '-'
            || c == '_'
            || c.is_alphanumeric()
            || matches!(c.general_category_group(), GeneralCategoryGroup::Mark);
        if !keep {
            continue;
        }
        if pending_space {
            slug.push('-');
            pending_space = false;
        }
        slug.push(c);
    }
    // Dropping characters can leave a pending space between two dashes; the
    // result is trimmed at both ends as specified.
    slug.trim_matches('-').to_owned()
}

/// Visible body text for a note preview. Headings, definitions, code, markup
/// and link destinations stay out of the excerpt. Inline text uses the same
/// decoder as heading titles, preserving line breaks for snippet selection.
///
/// Call on individual blocks from a bounded prefix, in document order.
#[must_use]
pub fn block_preview_text(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
    block: &RedNode,
) -> String {
    let mut text = String::new();
    preview_into(tree, source, block, &mut text);
    text
}

fn preview_into(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
    node: &RedNode,
    out: &mut String,
) {
    use SyntaxKind as K;
    match node.kind() {
        K::InlineContent => plain_text(source, &tree.inline(source, node), out, '\n'),
        K::MathBody => out.push_str(&text_without_prefixes(source, node)),
        K::Paragraph
        | K::BlockQuote
        | K::Callout
        | K::List
        | K::ListItem
        | K::MathBlock
        | K::Table
        | K::TableBodyRow
        | K::TableHeaderRow
        | K::TableCell => {
            let cells = matches!(node.kind(), K::TableHeaderRow | K::TableBodyRow);
            let mut first = true;
            for child in node.child_nodes() {
                let end = out.len();
                if !first {
                    out.push_str(if cells { " · " } else { "\n" });
                }
                let start = out.len();
                preview_into(tree, source, &child, out);
                if out[start..].trim().is_empty() {
                    out.truncate(end);
                } else {
                    first = false;
                }
            }
        }
        _ => {}
    }
}

/// Appends the plain text of resolved inline content to `out`.
///
/// Recursion follows inline nesting, which the inline parser caps.
fn plain_text(
    source: &(impl TextSource + ?Sized),
    node: &RedNode,
    out: &mut String,
    line_break: char,
) {
    let children: Vec<RedElement> = node.children().collect();
    elements_text(source, &children, out, line_break);
}

fn elements_text(
    source: &(impl TextSource + ?Sized),
    children: &[RedElement],
    out: &mut String,
    line_break: char,
) {
    for piece in inline_pieces(source, children) {
        match piece {
            InlinePiece::Text(text) => out.push_str(&text),
            InlinePiece::Node(node) => node_text(source, node, out, line_break),
        }
    }
}

fn node_text(
    source: &(impl TextSource + ?Sized),
    node: &RedNode,
    out: &mut String,
    line_break: char,
) {
    match node.kind() {
        SyntaxKind::CodeSpan => out.push_str(&code_span_text(source, node, false)),
        SyntaxKind::InlineMath => {
            if let Some(body) = child_of_kind(node, SyntaxKind::MathBody) {
                out.push_str(&text_without_prefixes(source, &body));
            }
        }
        SyntaxKind::Link | SyntaxKind::Image => {
            if let Some(text) = child_of_kind(node, SyntaxKind::LinkText) {
                let children: Vec<RedElement> = text.children().collect();
                if let Some(inner) = children.get(1..children.len().saturating_sub(1)) {
                    elements_text(source, inner, out, line_break);
                }
            }
        }
        SyntaxKind::Autolink => {
            let raw = text_without_prefixes(source, node);
            let inner = raw
                .strip_prefix('<')
                .map_or(raw.as_str(), |rest| rest.strip_suffix('>').unwrap_or(rest));
            out.push_str(inner);
        }
        SyntaxKind::Escape => {
            let raw = text_without_prefixes(source, node);
            out.push_str(raw.get(1..).unwrap_or_default());
        }
        SyntaxKind::CharacterReference => {
            let raw = text_without_prefixes(source, node);
            out.push_str(&decode_reference(&raw).unwrap_or(raw));
        }
        SyntaxKind::SoftBreak | SyntaxKind::HardBreak => out.push(line_break),
        SyntaxKind::InlineHtml | SyntaxKind::FootnoteRef | SyntaxKind::ContainerPrefix => {}
        SyntaxKind::OpenDelim | SyntaxKind::CloseDelim => {}
        _ => plain_text(source, node, out, line_break),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_follow_the_unified_rule() {
        assert_eq!(slugify("Hello, World!"), "hello-world");
        assert_eq!(slugify("  Spaced   out  "), "spaced-out");
        assert_eq!(slugify("中文 标题"), "中文-标题");
        assert_eq!(slugify("snake_case-and-dash"), "snake_case-and-dash");
        assert_eq!(slugify("🙂 only emoji 🙂"), "only-emoji");
        assert_eq!(slugify("🙂"), "");
        assert_eq!(slugify("Ünï Cödé"), "ünï-cödé");
        assert_eq!(slugify("e\u{301}cole"), "e\u{301}cole");
    }

    #[test]
    fn duplicate_slugs_are_numbered() {
        let mut used = HashSet::new();
        let mut counters = HashMap::new();
        let mut next = |base: &str| unique_slug(base, &mut used, &mut counters);
        assert_eq!(next("a"), "a");
        assert_eq!(next("a"), "a-1");
        assert_eq!(next("a-1"), "a-1-1");
        assert_eq!(next("a"), "a-2");
        assert_eq!(next(""), "section");
        assert_eq!(next(""), "section-1");
    }
}
