//! The document outline and heading slugs (docs §5.2).
//!
//! One slug rule serves the outline, in-document `#anchor` links, the MCP
//! `section_slug` and the export anchors, so they always agree.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use pica_buffer::{BufferOffset, TextSource};
use unicode_properties::{GeneralCategoryGroup, UnicodeGeneralCategory};

use crate::cst::{child_of_kind, collect_text, first_token, text_without_prefixes};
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
    for index in 0..tree.top_level_count() {
        let Some(heading) = tree.top_level_block(index) else {
            continue;
        };
        if heading.kind() != SyntaxKind::Heading {
            continue;
        }
        let marker = child_of_kind(&heading, SyntaxKind::HeadingMarker);
        let content = child_of_kind(&heading, SyntaxKind::InlineContent);
        let title = content
            .as_ref()
            .map(|content| {
                let resolved = tree.inline(source, content);
                let mut text = String::new();
                plain_text(source, &resolved, &mut text);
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

/// Appends the plain text of resolved inline content to `out`.
///
/// Recursion follows inline nesting, which the inline parser caps.
fn plain_text(source: &(impl TextSource + ?Sized), node: &RedNode, out: &mut String) {
    let children: Vec<RedElement> = node.children().collect();
    elements_text(source, &children, out);
}

fn elements_text(source: &(impl TextSource + ?Sized), children: &[RedElement], out: &mut String) {
    for (index, child) in children.iter().enumerate() {
        match child {
            RedElement::Token(token) => {
                let mut text = source.slice(token.range()).into_owned();
                let before_soft_break = matches!(
                    children.get(index + 1),
                    Some(RedElement::Node(next)) if next.kind() == SyntaxKind::SoftBreak
                );
                if before_soft_break && token.kind() == TokenKind::Whitespace {
                    if let Some(trimmed) = text.strip_suffix(' ') {
                        text.truncate(trimmed.len());
                    }
                }
                out.push_str(&text);
            }
            RedElement::Node(node) => node_text(source, node, out),
        }
    }
}

fn node_text(source: &(impl TextSource + ?Sized), node: &RedNode, out: &mut String) {
    match node.kind() {
        SyntaxKind::CodeSpan => {
            let raw = collect_text(source, node, |kind| {
                matches!(
                    kind,
                    SyntaxKind::OpenDelim | SyntaxKind::CloseDelim | SyntaxKind::ContainerPrefix
                )
            });
            let text = raw.replace(['\r', '\n'], " ");
            let padded = text.len() > 2
                && text.starts_with(' ')
                && text.ends_with(' ')
                && text.chars().any(|c| c != ' ');
            out.push_str(if padded {
                text.get(1..text.len() - 1).unwrap_or_default()
            } else {
                &text
            });
        }
        SyntaxKind::InlineMath => {
            if let Some(body) = child_of_kind(node, SyntaxKind::MathBody) {
                out.push_str(&text_without_prefixes(source, &body));
            }
        }
        SyntaxKind::Link | SyntaxKind::Image => {
            if let Some(text) = child_of_kind(node, SyntaxKind::LinkText) {
                let children: Vec<RedElement> = text.children().collect();
                if let Some(inner) = children.get(1..children.len().saturating_sub(1)) {
                    elements_text(source, inner, out);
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
        SyntaxKind::SoftBreak | SyntaxKind::HardBreak => out.push(' '),
        SyntaxKind::InlineHtml | SyntaxKind::FootnoteRef | SyntaxKind::ContainerPrefix => {}
        SyntaxKind::OpenDelim | SyntaxKind::CloseDelim => {}
        _ => plain_text(source, node, out),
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
