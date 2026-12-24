//! Optional CJK ↔ Latin / digit / inline-code spacing for Level 1/2 formatting.
//!
//! Strictly operates on prose inside resolved `InlineContent` trees, skipping
//! code span bodies, inline math, raw HTML, autolinks, link destinations/titles,
//! escapes, character references, and inline URLs.

use pica_buffer::{BufferOffset, TextSource};
use pica_markdown::{RedElement, RedNode, SyntaxKind, SyntaxTree, TokenKind};

use super::sink::Sink;

/// Inserts a single ASCII space between adjacent CJK ideographs and ASCII
/// alphanumerics or inline code spans inside `resolved_inline`.
pub(super) fn plan_inline(sink: &mut Sink<'_>, _tree: &SyntaxTree, resolved_inline: &RedNode) {
    let mut stack = vec![resolved_inline.clone()];
    while let Some(node) = stack.pop() {
        if is_skipped_inline(node.kind()) {
            continue;
        }
        let children: Vec<RedElement> = node.children().collect();
        // 1. Prose text token internal CJK <-> ASCII alphanumeric boundaries,
        //    tracking URLs across punctuation tokens (`https`, `:`, `/`, `.`).
        let mut in_url = false;
        for (idx, child) in children.iter().enumerate() {
            match child {
                RedElement::Token(tok) => {
                    let raw = sink.text().slice(tok.range());
                    if tok.kind() == TokenKind::Whitespace || tok.kind() == TokenKind::LineEnding {
                        in_url = false;
                        continue;
                    }
                    let starts_url = tok.kind() == TokenKind::Text
                        && matches!(
                            children.get(idx + 1),
                            Some(RedElement::Token(next)) if next.kind() == TokenKind::Colon
                        )
                        && (raw.ends_with("http")
                            || raw.ends_with("https")
                            || raw.ends_with("mailto"));
                    if starts_url {
                        in_url = true;
                        space_within_text(sink, tok.range(), true);
                        continue;
                    }
                    if in_url {
                        if raw.chars().any(|c| {
                            c.is_whitespace()
                                || matches!(c, ')' | ']' | '>' | '"' | '。' | '，' | '；')
                        }) {
                            in_url = false;
                        }
                        continue;
                    }
                    if tok.kind() == TokenKind::Text {
                        space_within_text(sink, tok.range(), false);
                    }
                }
                RedElement::Node(inner) => {
                    in_url = false;
                    if !is_skipped_inline(inner.kind()) {
                        stack.push(inner.clone());
                    }
                }
            }
        }
        // 2. Adjacent sibling boundaries involving `CodeSpan` or split prose tokens.
        for pair in children.windows(2) {
            let [left, right] = pair else { continue };
            if left.range().end != right.range().start {
                continue;
            }
            let left_is_code =
                matches!(left, RedElement::Node(n) if n.kind() == SyntaxKind::CodeSpan);
            let right_is_code =
                matches!(right, RedElement::Node(n) if n.kind() == SyntaxKind::CodeSpan);
            if left_is_code && is_prose_token(right) {
                let next_char = sink.text().slice(right.range()).chars().next();
                if next_char.is_some_and(is_cjk_ideograph) {
                    sink.replace(right.range().start..right.range().start, " ");
                }
            } else if right_is_code && is_prose_token(left) {
                let prev_char = sink.text().slice(left.range()).chars().next_back();
                if prev_char.is_some_and(is_cjk_ideograph) {
                    sink.replace(right.range().start..right.range().start, " ");
                }
            } else if is_prose_token(left) && is_prose_token(right) {
                let prev_char = sink.text().slice(left.range()).chars().next_back();
                let next_char = sink.text().slice(right.range()).chars().next();
                if let (Some(a), Some(b)) = (prev_char, next_char)
                    && needs_space_between(a, b)
                    && !boundary_inside_url(sink, left.range().start, right.range().end)
                {
                    sink.replace(right.range().start..right.range().start, " ");
                }
            }
        }
    }
}

fn is_skipped_inline(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::CodeSpan
            | SyntaxKind::InlineMath
            | SyntaxKind::InlineHtml
            | SyntaxKind::Autolink
            | SyntaxKind::Destination
            | SyntaxKind::Title
            | SyntaxKind::Escape
            | SyntaxKind::CharacterReference
            | SyntaxKind::FootnoteRef
            | SyntaxKind::ContainerPrefix
            | SyntaxKind::HardBreak
            | SyntaxKind::SoftBreak
    )
}

fn is_prose_token(element: &RedElement) -> bool {
    matches!(element, RedElement::Token(tok) if tok.kind() == TokenKind::Text)
}

fn space_within_text(
    sink: &mut Sink<'_>,
    range: std::ops::Range<BufferOffset>,
    trailing_url_scheme: bool,
) {
    let text = sink.text().slice(range.clone()).into_owned();
    if text.is_ascii() {
        return;
    }
    let mut url_spans = find_url_spans(&text);
    if trailing_url_scheme {
        for scheme in ["https", "http", "mailto"] {
            if let Some(start) = text.strip_suffix(scheme).map(str::len) {
                url_spans.push(start..text.len());
                break;
            }
        }
    }
    let mut prev: Option<(usize, char)> = None;
    for (byte_idx, ch) in text.char_indices() {
        if let Some((_, prev_ch)) = prev
            && needs_space_between(prev_ch, ch)
            && !url_spans
                .iter()
                .any(|span| byte_idx >= span.start && byte_idx <= span.end)
        {
            let at = range.start + byte_idx;
            sink.replace(at..at, " ");
        }
        prev = Some((byte_idx, ch));
    }
}

fn boundary_inside_url(sink: &Sink<'_>, start: BufferOffset, end: BufferOffset) -> bool {
    let text = sink.text().slice(start..end);
    text.contains("http://") || text.contains("https://") || text.contains("mailto:")
}

fn find_url_spans(text: &str) -> Vec<std::ops::Range<usize>> {
    let mut spans = Vec::new();
    for prefix in ["https://", "http://", "mailto:"] {
        let mut cursor = 0usize;
        while let Some(rel) = text[cursor..].find(prefix) {
            let start = cursor + rel;
            let tail = &text[start..];
            let len = tail
                .find(|c: char| {
                    c.is_whitespace() || is_cjk_ideograph(c) || matches!(c, ')' | ']' | '>' | '"')
                })
                .unwrap_or(tail.len());
            spans.push(start..start + len);
            cursor = start + len.max(prefix.len());
        }
    }
    spans
}

const fn needs_space_between(left: char, right: char) -> bool {
    (is_cjk_ideograph(left) && right.is_ascii_alphanumeric())
        || (left.is_ascii_alphanumeric() && is_cjk_ideograph(right))
}

const fn is_cjk_ideograph(c: char) -> bool {
    matches!(
        c as u32,
        0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0x20000..=0x2A6DF
            | 0x2A700..=0x2B73F
            | 0x2B740..=0x2B81F
            | 0x2B820..=0x2CEAF
    )
}
