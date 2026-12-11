//! Lossless CST tag extraction (YAML/TOML frontmatter + inline `#tag` tokens)
//! for batch export `--tag` filtering.

use std::collections::HashSet;

use pica_buffer::{Rope, TextSource as _};
use pica_markdown::frontmatter::Frontmatter;
use pica_markdown::{RedElement, RedNode, SyntaxKind, SyntaxTree, TokenKind};
use serde_json::Value;

/// Extracts all lowercased frontmatter (`tags` / `tag`) and CST inline `#tag`
/// values from a parsed note without matching inside code blocks, math, or HTML.
#[must_use]
pub(crate) fn extract_note_tags_lower(tree: &SyntaxTree, rope: &Rope) -> HashSet<String> {
    let mut tags = HashSet::new();

    if let Some(first) = tree.root().child_nodes().next()
        && let Some(fm) = Frontmatter::read(rope, &first)
        && let Some(meta) = fm.metadata()
    {
        for (key, value) in &meta {
            if key.eq_ignore_ascii_case("tags") || key.eq_ignore_ascii_case("tag") {
                extract_frontmatter_tags(value, &mut tags);
            }
        }
    }

    for block in tree.root().child_nodes() {
        collect_inline_tags(rope, tree, &block, &mut tags);
    }

    tags
}

/// Normalizes a user- or frontmatter-supplied tag string to lowercase.
#[must_use]
pub(crate) fn normalize_tag_lower(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_start_matches('#').trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return None;
    }
    let collapsed: String = trimmed.split_whitespace().collect::<Vec<_>>().join(" ");
    (!collapsed.is_empty()).then(|| collapsed.to_lowercase())
}

fn extract_frontmatter_tags(value: &Value, out: &mut HashSet<String>) {
    match value {
        Value::String(raw) => {
            for part in raw.split([',', ';']) {
                if let Some(tag) = normalize_tag_lower(part) {
                    out.insert(tag);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                if let Some(raw) = item.as_str()
                    && let Some(tag) = normalize_tag_lower(raw)
                {
                    out.insert(tag);
                }
            }
        }
        _ => {}
    }
}

fn collect_inline_tags(rope: &Rope, tree: &SyntaxTree, node: &RedNode, out: &mut HashSet<String>) {
    match node.kind() {
        SyntaxKind::Frontmatter
        | SyntaxKind::FencedCodeBlock
        | SyntaxKind::IndentedCodeBlock
        | SyntaxKind::MathBlock
        | SyntaxKind::HtmlBlock
        | SyntaxKind::LinkReferenceDefinition
        | SyntaxKind::CodeSpan
        | SyntaxKind::InlineMath
        | SyntaxKind::Link
        | SyntaxKind::Image
        | SyntaxKind::Autolink
        | SyntaxKind::InlineHtml
        | SyntaxKind::Escape
        | SyntaxKind::FootnoteRef
        | SyntaxKind::HeadingMarker => return,
        SyntaxKind::InlineContent => {
            let resolved = tree.inline(rope, node);
            collect_inline_tags_resolved(rope, &resolved, out);
            return;
        }
        _ => {}
    }
    for child in node.child_nodes() {
        collect_inline_tags(rope, tree, &child, out);
    }
}

fn collect_inline_tags_resolved(rope: &Rope, node: &RedNode, out: &mut HashSet<String>) {
    match node.kind() {
        SyntaxKind::CodeSpan
        | SyntaxKind::InlineMath
        | SyntaxKind::Link
        | SyntaxKind::Image
        | SyntaxKind::Autolink
        | SyntaxKind::InlineHtml
        | SyntaxKind::Escape
        | SyntaxKind::FootnoteRef => return,
        _ => {}
    }
    let children: Vec<RedElement> = node.children().collect();
    let mut i = 0;
    while i < children.len() {
        match &children[i] {
            RedElement::Node(child) => {
                collect_inline_tags_resolved(rope, child, out);
                i += 1;
            }
            RedElement::Token(tok) if tok.kind() == TokenKind::HashRun => {
                if rope.slice(tok.range()).as_ref() == "#"
                    && precedes_tag_boundary(rope, &children, i)
                {
                    let mut tag = String::new();
                    let mut expected = tok.range().end;
                    let mut j = i + 1;
                    while j < children.len() {
                        let RedElement::Token(next_tok) = &children[j] else {
                            break;
                        };
                        if next_tok.range().start != expected
                            || !matches!(
                                next_tok.kind(),
                                TokenKind::Text
                                    | TokenKind::HyphenRun
                                    | TokenKind::UnderscoreRun
                                    | TokenKind::OtherPunct
                            )
                        {
                            break;
                        }
                        let piece = rope.slice(next_tok.range());
                        let mut valid_len = 0_usize;
                        let mut stopped = false;
                        for ch in piece.chars() {
                            if ch.is_alphanumeric() || matches!(ch, '-' | '_' | '/') {
                                valid_len += ch.len_utf8();
                            } else {
                                stopped = true;
                                break;
                            }
                        }
                        if valid_len == 0 {
                            break;
                        }
                        tag.push_str(&piece[..valid_len]);
                        expected = next_tok.range().end;
                        j += 1;
                        if stopped {
                            break;
                        }
                    }
                    let cleaned = tag.trim_end_matches(['/', '-', '_']);
                    if !cleaned.is_empty()
                        && !cleaned.starts_with('/')
                        && cleaned.len() <= 128
                        && cleaned.chars().any(char::is_alphabetic)
                    {
                        out.insert(cleaned.to_lowercase());
                    }
                    i = j;
                } else {
                    i += 1;
                }
            }
            RedElement::Token(_) => i += 1,
        }
    }
}

fn precedes_tag_boundary(rope: &Rope, siblings: &[RedElement], index: usize) -> bool {
    if index == 0 {
        return true;
    }
    match &siblings[index - 1] {
        RedElement::Node(prev) => matches!(
            prev.kind(),
            SyntaxKind::SoftBreak | SyntaxKind::HardBreak | SyntaxKind::OpenDelim
        ),
        RedElement::Token(prev) => match prev.kind() {
            TokenKind::Whitespace
            | TokenKind::LineEnding
            | TokenKind::OpenParen
            | TokenKind::OpenBracket
            | TokenKind::Pipe => true,
            TokenKind::OtherPunct => rope
                .slice(prev.range())
                .chars()
                .next_back()
                .is_none_or(|c| !c.is_alphanumeric() && c != '_' && c != '/'),
            _ => false,
        },
    }
}
