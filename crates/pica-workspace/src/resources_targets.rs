//! Written Markdown and HTML link/media target extraction for resource probing
//! and workspace link indexing.

use std::ops::Range;

use pica_buffer::{BufferOffset, TextSource};
use pica_markdown::cst::{child_of_kind, has_token, link_target, text_without_prefixes};
use pica_markdown::{
    HtmlMediaAttr, RedNode, SyntaxKind, SyntaxTree, TokenKind, decode_reference,
    scan_html_link_attrs, unescape,
};

use crate::resources::{Target, owning};
use crate::scan::ScanCancel;

/// Visits every written Markdown destination (`Image`, `Link`,
/// `LinkReferenceDefinition`) and HTML link/media attribute (`<img|video|audio|source>`
/// `src`/`poster`, `<a href>`) in document order, skipping code blocks and code spans.
pub(crate) fn visit_written_targets(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
    cancel: &ScanCancel,
    mut visit: impl FnMut(Target, Range<BufferOffset>, bool),
) {
    let root = tree.root();
    let mut blocks = root.child_nodes();
    let mut stack = Vec::new();
    while let Some(node) = stack
        .pop()
        .or_else(|| blocks.next())
        .filter(|_| !cancel.is_cancelled())
    {
        match node.kind() {
            SyntaxKind::InlineContent => {
                if has_token(&node, TokenKind::OpenBracket) || has_token(&node, TokenKind::LessThan)
                {
                    let resolved = tree.inline(source, &node);
                    visit_written_inline(source, tree, &resolved, cancel, &mut visit);
                }
            }
            SyntaxKind::LinkReferenceDefinition => {
                if let Some(destination) = child_of_kind(&node, SyntaxKind::Destination) {
                    let raw = text_without_prefixes(source, &destination);
                    let decoded = raw
                        .strip_prefix('<')
                        .and_then(|inner| inner.strip_suffix('>'))
                        .unwrap_or(&raw);
                    let owner = owning(&destination);
                    visit(
                        Target::written(source, &destination, unescape(decoded)),
                        owner,
                        false,
                    );
                }
            }
            SyntaxKind::HtmlBlock => {
                let r = node.range();
                let raw = source.slice(r.clone());
                let owner = owning(&node);
                for attr in scan_html_link_attrs(&raw) {
                    visit(
                        html_target(r.start.get(), &attr),
                        owner.clone(),
                        attr.tag != "a",
                    );
                }
            }
            SyntaxKind::FencedCodeBlock | SyntaxKind::IndentedCodeBlock => {}
            _ => stack.extend(node.child_nodes()),
        }
    }
}

fn visit_written_inline(
    source: &(impl TextSource + ?Sized),
    tree: &SyntaxTree,
    root: &RedNode,
    cancel: &ScanCancel,
    visit: &mut impl FnMut(Target, Range<BufferOffset>, bool),
) {
    let mut stack = vec![root.clone()];
    while let Some(node) = stack.pop().filter(|_| !cancel.is_cancelled()) {
        match node.kind() {
            SyntaxKind::Image | SyntaxKind::Link if has_token(&node, TokenKind::OpenParen) => {
                if let (Some(destination), Some(target)) = (
                    child_of_kind(&node, SyntaxKind::Destination),
                    link_target(source, tree, &node),
                ) {
                    let owner = owning(&destination);
                    visit(
                        Target::written(source, &destination, target.destination),
                        owner,
                        node.kind() == SyntaxKind::Image,
                    );
                }
            }
            SyntaxKind::InlineHtml => {
                let r = node.range();
                let raw = source.slice(r.clone());
                let owner = owning(&node);
                for attr in scan_html_link_attrs(&raw) {
                    visit(
                        html_target(r.start.get(), &attr),
                        owner.clone(),
                        attr.tag != "a",
                    );
                }
            }
            SyntaxKind::CodeSpan | SyntaxKind::Destination | SyntaxKind::Title => continue,
            _ => {}
        }
        stack.extend(node.child_nodes().filter(|child| {
            !matches!(
                child.kind(),
                SyntaxKind::Destination | SyntaxKind::Title | SyntaxKind::CodeSpan
            )
        }));
    }
}

fn html_target(base: usize, attr: &HtmlMediaAttr) -> Target {
    let span = BufferOffset::new(base + attr.value_range.start)
        ..BufferOffset::new(base + attr.value_range.end);
    let raw = attr.value.clone();
    let raw_suffix = raw_suffix(&raw, true).to_owned();
    let destination = decode_html_entities(&raw);
    Target {
        destination,
        raw,
        raw_suffix,
        edit_span: span.clone(),
        span,
    }
}

fn decode_html_entities(raw: &str) -> String {
    if !raw.contains('&') {
        return raw.to_owned();
    }
    let mut out = String::with_capacity(raw.len());
    let mut at = 0;
    while let Some(character) = raw.get(at..).and_then(|rest| rest.chars().next()) {
        if character == '&'
            && let Some((end, decoded)) = raw[at..]
                .bytes()
                .take(40)
                .position(|byte| byte == b';')
                .and_then(|offset| {
                    let end = at + offset + 1;
                    decode_reference(&raw[at..end]).map(|decoded| (end, decoded))
                })
        {
            out.push_str(&decoded);
            at = end;
        } else {
            out.push(character);
            at += character.len_utf8();
        }
    }
    out
}

/// Finds the source token that decodes to the first query/fragment delimiter.
/// Keeping that token verbatim preserves backslash escapes (Markdown only) and
/// entities such as `&#35;` without confusing `#` inside the entity spelling
/// for a delimiter.
pub(crate) fn raw_suffix(raw: &str, html: bool) -> &str {
    let mut at = 0;
    while let Some(character) = raw.get(at..).and_then(|rest| rest.chars().next()) {
        let start = at;
        let is_delimiter = match character {
            '\\' if !html
                && raw
                    .as_bytes()
                    .get(at + 1)
                    .is_some_and(u8::is_ascii_punctuation) =>
            {
                let next = raw.as_bytes()[at + 1];
                at += 2;
                matches!(next, b'#' | b'?')
            }
            '&' => {
                let reference = raw[at..]
                    .bytes()
                    .take(40)
                    .position(|byte| byte == b';')
                    .and_then(|offset| {
                        let end = at + offset + 1;
                        decode_reference(&raw[at..end]).map(|decoded| (end, decoded))
                    });
                if let Some((end, decoded)) = reference {
                    at = end;
                    decoded.starts_with(['#', '?'])
                } else {
                    at += 1;
                    false
                }
            }
            _ => {
                at += character.len_utf8();
                matches!(character, '#' | '?')
            }
        };
        if is_delimiter {
            return &raw[start..];
        }
    }
    ""
}
