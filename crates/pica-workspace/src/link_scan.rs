//! Shared lossless CST destination span scanning and local path normalization.
//!
//! Used by scattered-media consolidation (`asset::collect`), vault reference
//! auditing (`asset::vault`), Quick Note migration (`inbox`), and portable
//! Markdown bundle export (`pica-export`). Delegates all HTML tag/attribute
//! scanning to `pica-markdown` so every consumer follows one tokenizer.

use std::ops::Range;
use std::path::{Component, Path};

use pica_buffer::Rope;
use pica_markdown::cst::{child_of_kind, has_token, link_target, text_without_prefixes};
use pica_markdown::{
    RedNode, SyntaxKind, SyntaxTree, TokenKind, scan_html_media_attrs, scan_html_media_references,
    unescape,
};

use crate::path::WorkspacePath;
use crate::uri::decode_link_component_lossy;

/// One Markdown or HTML media destination span extracted from a lossless CST.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DestinationSpan {
    /// Exact byte range of the destination inside `source_text`, excluding
    /// optional `<...>` angle brackets or HTML attribute quotes.
    pub byte_range: Range<usize>,
    /// Unescaped / trimmed destination value.
    pub decoded: String,
    /// `true` for Markdown embeds (`![]()`) and HTML media attributes.
    pub is_embed: bool,
}

/// Collects every Markdown (`Image`, `Link`, `LinkReferenceDefinition`) and
/// HTML (`<img|video|audio|source>` `src`/`poster`) destination span in `tree`,
/// skipping fenced/indented code blocks and inline code spans.
pub fn collect_destination_spans(
    tree: &SyntaxTree,
    rope: &Rope,
    source_text: &str,
    out: &mut Vec<DestinationSpan>,
) {
    let mut stack = vec![tree.root()];
    while let Some(node) = stack.pop() {
        match node.kind() {
            SyntaxKind::InlineContent => {
                if has_token(&node, TokenKind::OpenBracket) || has_token(&node, TokenKind::LessThan)
                {
                    let resolved = tree.inline(rope, &node);
                    collect_inline_spans(rope, tree, source_text, &resolved, out);
                }
            }
            SyntaxKind::LinkReferenceDefinition => {
                if let Some(dest) = child_of_kind(&node, SyntaxKind::Destination) {
                    let raw = text_without_prefixes(rope, &dest);
                    let trimmed = raw
                        .strip_prefix('<')
                        .and_then(|inner| inner.strip_suffix('>'))
                        .unwrap_or(&raw);
                    push_markdown_span(&dest, source_text, unescape(trimmed), false, out);
                }
            }
            SyntaxKind::HtmlBlock => {
                let r = node.range();
                if let Some(raw) = source_text.get(r.start.get()..r.end.get()) {
                    push_html_attr_spans(raw, r.start.get(), out);
                }
            }
            SyntaxKind::FencedCodeBlock | SyntaxKind::IndentedCodeBlock | SyntaxKind::CodeSpan => {}
            _ => stack.extend(node.child_nodes()),
        }
    }
}

/// Extracts all HTML media URLs (`src`, `poster`, `data`, `href`, `srcset`)
/// exclusively from CST `HtmlBlock` and `InlineHtml` nodes (never code blocks
/// or plain text).
pub(crate) fn collect_html_media_destinations(
    tree: &SyntaxTree,
    rope: &Rope,
    source_text: &str,
) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![tree.root()];
    while let Some(node) = stack.pop() {
        match node.kind() {
            SyntaxKind::HtmlBlock | SyntaxKind::InlineHtml => {
                let r = node.range();
                if let Some(raw) = source_text.get(r.start.get()..r.end.get()) {
                    out.extend(scan_html_media_references(raw).into_iter().map(|a| a.value));
                }
            }
            SyntaxKind::InlineContent => {
                if has_token(&node, TokenKind::LessThan) {
                    let resolved = tree.inline(rope, &node);
                    stack.extend(resolved.child_nodes());
                }
            }
            SyntaxKind::FencedCodeBlock | SyntaxKind::IndentedCodeBlock | SyntaxKind::CodeSpan => {}
            _ => stack.extend(node.child_nodes()),
        }
    }
    out
}

/// Applies non-overlapping `(byte_range, replacement)` edits to `source` in
/// descending byte order so earlier ranges stay valid. Returns `(updated, count)`.
#[must_use]
pub fn apply_span_replacements(
    source: &str,
    replacements: &mut [(Range<usize>, String)],
) -> (String, usize) {
    replacements.sort_by_key(|a| std::cmp::Reverse(a.0.start));
    let mut updated = source.to_owned();
    let mut applied = 0usize;
    let mut last_start = usize::MAX;
    for (range, replacement) in replacements.iter() {
        if range.end <= last_start && range.end <= updated.len() && range.start <= range.end {
            updated.replace_range(range.clone(), replacement);
            last_start = range.start;
            applied += 1;
        }
    }
    (updated, applied)
}

/// Splits a local relative or workspace-root-relative destination into
/// `(path_part, suffix_part)` where `suffix_part` begins with `?` or `#` (or is
/// empty). Returns `None` for empty destinations, anchors, backslashes, NULs,
/// protocol-relative URLs, or URI schemes (`https:`, `mailto:`, `data:`, ...).
#[must_use]
pub fn split_local_destination(dest: &str) -> Option<(&str, &str)> {
    let trimmed = dest.trim();
    if trimmed.is_empty()
        || trimmed.contains("://")
        || trimmed.starts_with("//")
        || trimmed.starts_with('#')
        || trimmed.contains(['\\', '\0'])
    {
        return None;
    }
    let split_at = trimmed.find(['?', '#']).unwrap_or(trimmed.len());
    let path_part = &trimmed[..split_at];
    let suffix_part = &trimmed[split_at..];
    if path_part.is_empty() {
        return None;
    }
    let head = path_part
        .trim_start_matches('/')
        .split('/')
        .next()
        .unwrap_or("");
    if head.contains(':') {
        return None;
    }
    Some((path_part, suffix_part))
}

/// Resolves a local path (percent-encoded, relative to `note` or `/`-rooted at
/// the workspace) into a normalized [`WorkspacePath`], returning `None` if it
/// escapes above the workspace root or is empty.
#[must_use]
pub(crate) fn resolve_local_wp(note: &WorkspacePath, raw_path: &str) -> Option<WorkspacePath> {
    let decoded = decode_link_component_lossy(raw_path);
    let (mut parts, rel) = if let Some(from_root) = decoded.strip_prefix('/') {
        (Vec::new(), from_root)
    } else {
        let base: Vec<String> = note
            .parent()
            .map(|p| p.components().map(str::to_owned).collect())
            .unwrap_or_default();
        (base, decoded.as_str())
    };
    for component in Path::new(rel).components() {
        match component {
            Component::Normal(part) => parts.push(part.to_str()?.to_owned()),
            Component::CurDir => {}
            Component::ParentDir => {
                parts.pop()?;
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    (!parts.is_empty()).then(|| WorkspacePath::from_normalized(parts.join("/")))
}

/// Splits a destination and resolves its local path against `note`.
#[must_use]
pub(crate) fn resolve_local_destination(
    note: &WorkspacePath,
    destination: &str,
) -> Option<WorkspacePath> {
    let (path_part, _) = split_local_destination(destination)?;
    resolve_local_wp(note, path_part)
}

fn collect_inline_spans(
    rope: &Rope,
    tree: &SyntaxTree,
    source_text: &str,
    root: &RedNode,
    out: &mut Vec<DestinationSpan>,
) {
    let mut stack = vec![root.clone()];
    while let Some(node) = stack.pop() {
        match node.kind() {
            SyntaxKind::Image | SyntaxKind::Link if has_token(&node, TokenKind::OpenParen) => {
                if let (Some(dest), Some(target)) = (
                    child_of_kind(&node, SyntaxKind::Destination),
                    link_target(rope, tree, &node),
                ) {
                    push_markdown_span(
                        &dest,
                        source_text,
                        target.destination,
                        node.kind() == SyntaxKind::Image,
                        out,
                    );
                }
            }
            SyntaxKind::InlineHtml => {
                let r = node.range();
                if let Some(raw) = source_text.get(r.start.get()..r.end.get()) {
                    push_html_attr_spans(raw, r.start.get(), out);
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

fn push_markdown_span(
    dest: &RedNode,
    source_text: &str,
    decoded: String,
    is_embed: bool,
    out: &mut Vec<DestinationSpan>,
) {
    let r = dest.range();
    let mut start = r.start.get();
    let mut end = r.end.get();
    if let Some(slice) = source_text.get(start..end)
        && slice.starts_with('<')
        && slice.ends_with('>')
        && end - start >= 2
    {
        start += 1;
        end -= 1;
    }
    out.push(DestinationSpan {
        byte_range: start..end,
        decoded,
        is_embed,
    });
}

fn push_html_attr_spans(html: &str, base_offset: usize, out: &mut Vec<DestinationSpan>) {
    for attr in scan_html_media_attrs(html) {
        out.push(DestinationSpan {
            byte_range: (base_offset + attr.value_range.start)
                ..(base_offset + attr.value_range.end),
            decoded: attr.value,
            is_embed: true,
        });
    }
}
