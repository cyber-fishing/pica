//! Shared lossless CST destination span scanning and local path normalization.
//!
//! Used by scattered-media consolidation (`asset::collect`), vault reference
//! auditing (`asset::vault`), Quick Note migration (`inbox`), and portable
//! Markdown bundle export (`pica-export`). Delegates all HTML tag/attribute
//! scanning to `pica-markdown` so every consumer follows one tokenizer.

use std::ops::Range;
use std::path::{Component, Path};

use pica_buffer::TextSource;
use pica_markdown::cst::{child_of_kind, has_token, link_target, text_without_prefixes};
use pica_markdown::{
    HtmlMediaAttr, RedNode, SyntaxKind, SyntaxTree, TokenKind, scan_html_media_attrs,
    scan_html_media_references, unescape,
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
    source: &(impl TextSource + ?Sized),
    source_text: &str,
    out: &mut Vec<DestinationSpan>,
) {
    visit_destinations(
        tree,
        source,
        source_text,
        scan_html_media_attrs,
        &mut |span| out.push(span),
    );
}

type HtmlScanner = fn(&str) -> Vec<HtmlMediaAttr>;

fn visit_destinations(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
    source_text: &str,
    html: HtmlScanner,
    out: &mut dyn FnMut(DestinationSpan),
) {
    // Keep only the current block's descendants alive, even in very long notes.
    let root = tree.root();
    let mut blocks = root.child_nodes();
    let mut stack = Vec::new();
    while let Some(node) = stack.pop().or_else(|| blocks.next()) {
        match node.kind() {
            SyntaxKind::InlineContent => {
                if has_token(&node, TokenKind::OpenBracket) || has_token(&node, TokenKind::LessThan)
                {
                    let resolved = tree.inline(source, &node);
                    collect_inline_spans(source, tree, source_text, &resolved, html, out);
                }
            }
            SyntaxKind::LinkReferenceDefinition => {
                if let Some(dest) = child_of_kind(&node, SyntaxKind::Destination) {
                    let raw = text_without_prefixes(source, &dest);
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
                    push_html_attr_spans(raw, r.start.get(), html, out);
                }
            }
            SyntaxKind::FencedCodeBlock | SyntaxKind::IndentedCodeBlock | SyntaxKind::CodeSpan => {}
            _ => stack.extend(node.child_nodes()),
        }
    }
}

/// Include read-only reference forms such as srcset, object and embed URLs
/// when protecting files. These ranges are not eligible for rewriting.
pub(crate) fn visit_media_references(
    tree: &SyntaxTree,
    source_text: &str,
    visit: &mut dyn FnMut(DestinationSpan),
) {
    visit_destinations(
        tree,
        source_text,
        source_text,
        scan_html_media_references,
        visit,
    );
}

/// Applies non-overlapping `(byte_range, replacement)` edits to `source` in
/// descending byte order so earlier ranges stay valid. Returns `(updated, count)`.
#[must_use]
pub fn apply_span_replacements(
    source: &str,
    replacements: &mut [(Range<usize>, String)],
) -> (String, usize) {
    replacements.sort_by_key(|a| std::cmp::Reverse(a.0.start));
    // Resolve overlaps from right to left, then copy each untouched byte once.
    // Repeated replace_range calls would shift the entire suffix for each link.
    let mut last_start = source.len();
    let mut selected = Vec::with_capacity(replacements.len());
    let mut capacity = source.len();
    for (range, replacement) in replacements.iter() {
        if range.end <= last_start && source.get(range.clone()).is_some() {
            last_start = range.start;
            capacity = capacity - range.len() + replacement.len();
            selected.push((range, replacement));
        }
    }
    let applied = selected.len();
    let mut updated = String::with_capacity(capacity);
    let mut start = 0;
    for (range, replacement) in selected.into_iter().rev() {
        updated.push_str(&source[start..range.start]);
        updated.push_str(replacement);
        start = range.end;
    }
    updated.push_str(&source[start..]);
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
    source: &(impl TextSource + ?Sized),
    tree: &SyntaxTree,
    source_text: &str,
    root: &RedNode,
    html: HtmlScanner,
    out: &mut dyn FnMut(DestinationSpan),
) {
    let mut stack = vec![root.clone()];
    while let Some(node) = stack.pop() {
        match node.kind() {
            SyntaxKind::Image | SyntaxKind::Link if has_token(&node, TokenKind::OpenParen) => {
                if let (Some(dest), Some(target)) = (
                    child_of_kind(&node, SyntaxKind::Destination),
                    link_target(source, tree, &node),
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
                    push_html_attr_spans(raw, r.start.get(), html, out);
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
    out: &mut dyn FnMut(DestinationSpan),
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
    out(DestinationSpan {
        byte_range: start..end,
        decoded,
        is_embed,
    });
}

fn push_html_attr_spans(
    html: &str,
    base_offset: usize,
    scan: HtmlScanner,
    out: &mut dyn FnMut(DestinationSpan),
) {
    for attr in scan(html) {
        out(DestinationSpan {
            byte_range: (base_offset + attr.value_range.start)
                ..(base_offset + attr.value_range.end),
            decoded: attr.value,
            is_embed: true,
        });
    }
}
