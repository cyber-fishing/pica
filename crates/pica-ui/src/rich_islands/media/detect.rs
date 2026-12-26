//! CST-based discovery of standalone and inline Markdown/HTML media embeds.

use std::ops::Range;

use pica_buffer::{BufferOffset, Revision, Rope, TextSource};
use pica_editor::{
    DocumentSession, Leaf, LeafKind, PaneState, RunStyle, ViewportProjection, present_block,
};
use pica_markdown::{
    HtmlImageTag, RedElement, RedNode, SyntaxKind, SyntaxTree, TokenKind, scan_html_img_tags,
};

use super::size_attr::*;

/// One standalone `![alt](destination)` media embed discovered from CST runs.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct MediaEmbed {
    /// Document revision that produced this embed.
    pub revision: Revision,
    /// Top-level Markdown block index containing this embed (stable across typing above it).
    pub block_index: usize,
    /// Raw destination reported by the CST.
    pub destination: String,
    /// Visible alt text without syntax delimiters or `|width` suffix.
    pub alt: String,
    /// Optional explicit display size parsed from `![alt|width]` or `<img width="...">`.
    pub size_spec: Option<ImageSizeSpec>,
    /// Optional explicit intrinsic `[width, height]` pixels declared on HTML `<img width height>`.
    pub intrinsic_hint: Option<[u32; 2]>,
    /// Source byte range of the containing paragraph/HTML leaf.
    pub range: Range<BufferOffset>,
    /// Exact source byte range of this specific image syntax node (`![...](...)` or `<img ...>`).
    pub node_range: Range<BufferOffset>,
}

/// Fast zero-allocation prefilter over raw UTF-8 bytes: a Markdown block can
/// contain an image or HTML media embed only if it contains `![` (inline or
/// reference image) or an ASCII `<img` / `<video` / `<audio` tag.
#[must_use]
pub(crate) fn bytes_may_contain_media(bytes: &[u8]) -> bool {
    if bytes.windows(2).any(|w| w == b"![") {
        return true;
    }
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'<'
            && let Some(rest) = bytes.get(idx + 1..)
            && (rest
                .get(..3)
                .is_some_and(|s| s.eq_ignore_ascii_case(b"img"))
                || rest.get(..5).is_some_and(|s| {
                    s.eq_ignore_ascii_case(b"video") || s.eq_ignore_ascii_case(b"audio")
                }))
        {
            return true;
        }
    }
    false
}

/// Fast zero-allocation prefilter: a Markdown block can contain an image or
/// HTML media embed only if its raw source contains `![` or an ASCII
/// `<img` / `<video` / `<audio` tag.
pub(crate) fn slice_may_contain_media(rope: &Rope, range: &Range<BufferOffset>) -> bool {
    let raw = rope.slice(range.clone());
    bytes_may_contain_media(raw.as_bytes())
}

/// Detects all media embeds (`![alt](destination)`, `![](destination)`,
/// reference images `![alt][ref]`, inline images inside multi-line paragraphs such
/// as `如图所示：\n![](fig.png)`, and `<img src="...">` HTML embeds) in `document`
/// when `pane` is in a rendered projection (`LiveWysiwyg` or `Reading`).
///
/// Returns an empty list in `RawSource` mode. Always includes every embed in the
/// document regardless of where the caret sits so moving the caret off an image
/// reveals a ready preview immediately instead of stalling on a permanent loading card.
#[must_use]
pub(crate) fn detect_media_embeds(document: &DocumentSession, pane: &PaneState) -> Vec<MediaEmbed> {
    detect_for_projection(document, pane.projection())
}

pub(crate) fn detect_for_projection(
    document: &DocumentSession,
    policy: pica_editor::ProjectionPolicy,
) -> Vec<MediaEmbed> {
    detect_in_range(document, policy, 0..document.syntax().top_level_count())
}

pub(crate) fn detect_in_range(
    document: &DocumentSession,
    policy: pica_editor::ProjectionPolicy,
    rows: Range<usize>,
) -> Vec<MediaEmbed> {
    if !policy.is_rendered() {
        return Vec::new();
    }
    let revision = document.revision();
    let mut projection: Option<ViewportProjection> = None;

    let mut embeds = Vec::new();
    for index in rows {
        let Some(top_range) = document.syntax().top_level_range(index) else {
            continue;
        };
        if !slice_may_contain_media(document.text(), &top_range) {
            continue;
        }
        let proj = projection.get_or_insert_with(|| {
            ViewportProjection::new(document.text(), document.syntax(), policy, &[], None)
        });
        let Some(block) = present_block(document.text(), document.syntax(), proj, index) else {
            continue;
        };
        for leaf in &block.leaves {
            if let Some(item) = standalone_media_in_cst(
                document.text(),
                document.syntax(),
                &leaf.kind,
                &leaf.content_range,
            ) {
                embeds.push(item.into_media_embed(revision, index, leaf.range.clone()));
            } else {
                let found = media_embeds_in_cst(
                    document.text(),
                    document.syntax(),
                    &leaf.kind,
                    &leaf.content_range,
                );
                if !found.is_empty() {
                    embeds.extend(
                        found
                            .into_iter()
                            .map(|item| item.into_media_embed(revision, index, leaf.range.clone())),
                    );
                } else if let Some((destination, raw_alt)) = standalone_media(document.text(), leaf)
                {
                    let (clean_alt, size_spec) = parse_alt_with_size_spec(&raw_alt);
                    embeds.push(MediaEmbed {
                        revision,
                        block_index: index,
                        destination,
                        alt: clean_alt.to_owned(),
                        size_spec,
                        intrinsic_hint: None,
                        range: leaf.range.clone(),
                        node_range: leaf.content_range.clone(),
                    });
                }
            }
        }
    }
    embeds
}

/// Extracts all media embeds occurring inside a single leaf (whether standalone or
/// alongside prose, e.g. `如下所示：\n![](fig.png)`). Returns `(embeds, is_standalone)`.
#[must_use]
pub(crate) fn leaf_media_embeds(
    document: &DocumentSession,
    leaf: &crate::document::LeafSnapshot,
) -> (Vec<MediaEmbed>, bool) {
    if let Some(embed) = standalone_media_from_leaf(document, leaf) {
        return (vec![embed], true);
    }
    let revision = document.revision();
    let block_index = document
        .syntax()
        .top_level_index_at(leaf.range.start)
        .unwrap_or(0);
    let embeds = media_embeds_in_cst(
        document.text(),
        document.syntax(),
        &leaf.kind,
        &leaf.content_range,
    )
    .into_iter()
    .map(|item| item.into_media_embed(revision, block_index, leaf.range.clone()))
    .collect();
    (embeds, false)
}

pub(crate) struct ExtractedCstEmbed {
    pub(crate) destination: String,
    pub(crate) alt: String,
    pub(crate) size_spec: Option<ImageSizeSpec>,
    pub(crate) intrinsic_hint: Option<[u32; 2]>,
    pub(crate) node_range: Range<BufferOffset>,
}

impl ExtractedCstEmbed {
    pub(super) fn into_media_embed(
        self,
        revision: Revision,
        block_index: usize,
        range: Range<BufferOffset>,
    ) -> MediaEmbed {
        MediaEmbed {
            revision,
            block_index,
            destination: self.destination,
            alt: self.alt,
            size_spec: self.size_spec,
            intrinsic_hint: self.intrinsic_hint,
            range,
            node_range: self.node_range,
        }
    }
}

/// Extracts every `SyntaxKind::Image` and `<img src="...">` inside `content_range`,
/// even when the paragraph also contains surrounding prose or multiple images.
pub(super) fn media_embeds_in_cst(
    rope: &Rope,
    syntax: &SyntaxTree,
    kind: &LeafKind,
    content_range: &Range<BufferOffset>,
) -> Vec<ExtractedCstEmbed> {
    if !slice_may_contain_media(rope, content_range) {
        return Vec::new();
    }
    match kind {
        LeafKind::HtmlBlock => {
            let raw = rope.slice(content_range.clone()).into_owned();
            extract_all_html_imgs(&raw, content_range.start)
        }
        LeafKind::Paragraph => {
            let Some(para) = find_cst_node_at(syntax, content_range, SyntaxKind::Paragraph) else {
                return Vec::new();
            };
            let Some(inline_content) = para
                .child_nodes()
                .find(|n| n.kind() == SyntaxKind::InlineContent)
            else {
                return Vec::new();
            };
            let mut out = Vec::new();
            extract_inline_embeds(rope, syntax, &inline_content, &mut out);
            out
        }
        LeafKind::Table => extract_table_inline_embeds(rope, syntax, content_range),
        _ => Vec::new(),
    }
}

/// Extracts all inline media embeds (`![alt](url)`, empty-alt `![](url)`, `<img ...>`)
/// from a single table cell CST range.
#[must_use]
pub(crate) fn extract_table_cell_embeds(
    rope: &Rope,
    syntax: &SyntaxTree,
    node: &RedNode,
    cell_range: &Range<BufferOffset>,
) -> Vec<ExtractedCstEmbed> {
    if cell_range.start >= cell_range.end || !slice_may_contain_media(rope, cell_range) {
        return Vec::new();
    }
    let mut out = Vec::new();
    for inline in node
        .child_nodes()
        .filter(|n| n.kind() == SyntaxKind::InlineContent)
    {
        extract_inline_embeds(rope, syntax, &inline, &mut out);
    }
    out.retain(|e| cell_range.start <= e.node_range.start && e.node_range.end <= cell_range.end);
    out.sort_by_key(|e| e.node_range.start);
    out
}

pub(super) fn extract_table_inline_embeds(
    rope: &Rope,
    syntax: &SyntaxTree,
    table_range: &Range<BufferOffset>,
) -> Vec<ExtractedCstEmbed> {
    let Some(table) = find_cst_node_at(syntax, table_range, SyntaxKind::Table) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut stack: Vec<RedNode> = table.child_nodes().collect();
    stack.reverse();
    while let Some(node) = stack.pop() {
        if node.kind() == SyntaxKind::InlineContent {
            extract_inline_embeds(rope, syntax, &node, &mut out);
        } else {
            let children: Vec<RedNode> = node.child_nodes().collect();
            stack.extend(children.into_iter().rev());
        }
    }
    out
}

pub(crate) fn extract_cst_image_node(
    rope: &Rope,
    syntax: &SyntaxTree,
    node: &RedNode,
) -> Option<ExtractedCstEmbed> {
    let target = pica_markdown::cst::link_target(rope, syntax, node)?;
    if target.destination.is_empty() {
        return None;
    }
    let raw_alt = node
        .child_nodes()
        .find(|n| n.kind() == SyntaxKind::LinkText)
        .map(|lt| {
            let s = rope.slice(lt.range()).into_owned();
            s.strip_prefix('[')
                .and_then(|s| s.strip_suffix(']'))
                .unwrap_or(&s)
                .to_owned()
        })
        .unwrap_or_default();
    let (clean_alt, size_spec) = parse_alt_with_size_spec(&raw_alt);
    Some(ExtractedCstEmbed {
        destination: target.destination,
        alt: clean_alt.to_owned(),
        size_spec,
        intrinsic_hint: None,
        node_range: node.range(),
    })
}

pub(super) fn extract_inline_embeds(
    rope: &Rope,
    syntax: &SyntaxTree,
    inline_content: &RedNode,
    out: &mut Vec<ExtractedCstEmbed>,
) {
    let inline = syntax.inline(rope, inline_content);
    let mut stack: Vec<RedNode> = inline.child_nodes().collect();
    stack.reverse();
    while let Some(node) = stack.pop() {
        match node.kind() {
            SyntaxKind::Image => {
                if let Some(embed) = extract_cst_image_node(rope, syntax, &node) {
                    out.push(embed);
                }
            }
            SyntaxKind::InlineHtml => {
                let r = node.range();
                let raw = rope.slice(r.clone()).into_owned();
                out.extend(extract_all_html_imgs(&raw, r.start));
            }
            _ => {
                let children: Vec<RedNode> = node.child_nodes().collect();
                stack.extend(children.into_iter().rev());
            }
        }
    }
}

pub(super) fn extracted_embed_from_html_img(
    raw: &str,
    tag: HtmlImageTag,
    node_range: Range<BufferOffset>,
) -> ExtractedCstEmbed {
    let tag_slice = &raw[tag.tag_range];
    let attrs = tag_slice
        .get(4..tag_slice.len().saturating_sub(1))
        .unwrap_or("")
        .trim_end_matches('/');
    let (clean_alt, alt_spec) = parse_alt_with_size_spec(tag.alt.trim());
    let size_spec = parse_html_width_spec(attrs).or(alt_spec);
    let intrinsic_hint = parse_html_intrinsic_dims(attrs);
    ExtractedCstEmbed {
        destination: tag.src,
        alt: clean_alt.to_owned(),
        size_spec,
        intrinsic_hint,
        node_range,
    }
}

/// Scans an HTML fragment for every `<img ... src="...">` tag in source order.
pub(crate) fn extract_all_html_imgs(
    raw: &str,
    base_offset: BufferOffset,
) -> Vec<ExtractedCstEmbed> {
    scan_html_img_tags(raw)
        .into_iter()
        .map(|tag| {
            let start = BufferOffset::new(base_offset.get().saturating_add(tag.tag_range.start));
            let end = BufferOffset::new(base_offset.get().saturating_add(tag.tag_range.end));
            extracted_embed_from_html_img(raw, tag, start..end)
        })
        .collect()
}

/// Detects whether a single projected [`crate::document::LeafSnapshot`] is a
/// standalone media embed in O(leaf), supporting empty alt text `![](img.png)`,
/// reference images `![alt][id]`, and standalone `<img src="...">` HTML embeds.
#[must_use]
pub(crate) fn standalone_media_from_leaf(
    document: &DocumentSession,
    leaf: &crate::document::LeafSnapshot,
) -> Option<MediaEmbed> {
    let revision = document.revision();
    let block_index = document
        .syntax()
        .top_level_index_at(leaf.range.start)
        .unwrap_or(0);
    if let Some(item) = standalone_media_in_cst(
        document.text(),
        document.syntax(),
        &leaf.kind,
        &leaf.content_range,
    ) {
        return Some(item.into_media_embed(revision, block_index, leaf.range.clone()));
    }
    if !matches!(leaf.kind, LeafKind::Paragraph) {
        return None;
    }
    let (destination, raw_alt) = standalone_media_from_runs(leaf.runs.iter().map(|run| {
        (
            run.style,
            run.link.as_ref().map(|link| link.destination.as_str()),
            std::borrow::Cow::Borrowed(run.text.as_str()),
        )
    }))?;
    let (clean_alt, size_spec) = parse_alt_with_size_spec(&raw_alt);
    Some(MediaEmbed {
        revision,
        block_index,
        destination,
        alt: clean_alt.to_owned(),
        size_spec,
        intrinsic_hint: None,
        range: leaf.range.clone(),
        node_range: leaf.content_range.clone(),
    })
}

/// Inspects the canonical `pica-markdown` CST for a standalone image inside
/// `content_range` — handles `![](path.png)` (empty alt), `![alt](path.png)`,
/// reference images `![alt][ref]`, and standalone HTML `<img src="path.png">`.
pub(super) fn standalone_media_in_cst(
    rope: &Rope,
    syntax: &SyntaxTree,
    kind: &LeafKind,
    content_range: &Range<BufferOffset>,
) -> Option<ExtractedCstEmbed> {
    match kind {
        LeafKind::HtmlBlock => {
            let raw = rope.slice(content_range.clone()).into_owned();
            parse_standalone_html_img(&raw, content_range.clone())
        }
        LeafKind::Paragraph => {
            let para = find_cst_node_at(syntax, content_range, SyntaxKind::Paragraph)?;
            let inline_content = para
                .child_nodes()
                .find(|n| n.kind() == SyntaxKind::InlineContent)?;
            let inline = syntax.inline(rope, &inline_content);
            let mut image_node: Option<RedNode> = None;
            let mut html_only = true;
            let mut has_html = false;
            for child in inline.children() {
                match child {
                    RedElement::Token(tok) => {
                        if matches!(tok.kind(), TokenKind::Whitespace | TokenKind::LineEnding)
                            || rope.slice(tok.range()).trim().is_empty()
                        {
                            continue;
                        }
                        return None;
                    }
                    RedElement::Node(node) => match node.kind() {
                        SyntaxKind::Image if image_node.is_none() && !has_html => {
                            html_only = false;
                            image_node = Some(node);
                        }
                        SyntaxKind::InlineHtml if html_only && image_node.is_none() => {
                            has_html = true;
                        }
                        _ => return None,
                    },
                }
            }
            if let Some(img) = image_node {
                return extract_cst_image_node(rope, syntax, &img);
            }
            if has_html {
                let raw = rope.slice(content_range.clone()).into_owned();
                return parse_standalone_html_img(&raw, content_range.clone());
            }
            None
        }
        _ => None,
    }
}

pub(super) fn find_cst_node_at(
    syntax: &SyntaxTree,
    content_range: &Range<BufferOffset>,
    target_kind: SyntaxKind,
) -> Option<RedNode> {
    let root = syntax.top_level_block_at(content_range.start)?;
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        let range = node.range();
        if content_range.start < range.start || content_range.end > range.end {
            continue;
        }
        if node.kind() == target_kind && range == *content_range {
            return Some(node);
        }
        for child in node.child_nodes() {
            stack.push(child);
        }
    }
    None
}

/// Extracts `ExtractedCstEmbed` when `raw` is a standalone HTML `<img>` embed
/// (optionally wrapped in `<p>`, `<div>`, `<figure>`, or `<center>` with no extra text).
pub(super) fn parse_standalone_html_img(
    raw: &str,
    node_range: Range<BufferOffset>,
) -> Option<ExtractedCstEmbed> {
    let mut s = raw.trim();
    if s.is_empty() || !s.starts_with('<') || !s.ends_with('>') {
        return None;
    }
    // Peel simple outer wrapper tags like `<p align="center">...</p>` or `<div>...</div>`.
    for _ in 0..4 {
        let lower = s.to_ascii_lowercase();
        let wrapper = ["p", "div", "figure", "center"].into_iter().find(|tag| {
            lower.starts_with(&format!("<{tag}"))
                && lower
                    .as_bytes()
                    .get(tag.len() + 1)
                    .is_some_and(|b| b.is_ascii_whitespace() || *b == b'>')
        });
        let Some(tag) = wrapper else {
            break;
        };
        let open_end = s.find('>')?;
        let close_pat = format!("</{tag}>");
        if !lower.ends_with(&close_pat) || open_end + 1 > s.len() - close_pat.len() {
            return None;
        }
        s = s[open_end + 1..s.len() - close_pat.len()].trim();
    }
    // Must be a single `<img ...>` tag covering all of `s` with no trailing sibling HTML/text.
    let mut tags = scan_html_img_tags(s);
    if tags.len() != 1 || tags[0].tag_range != (0..s.len()) {
        return None;
    }
    let tag = tags.swap_remove(0);
    Some(extracted_embed_from_html_img(s, tag, node_range))
}

pub(super) fn find_html_tag_end(tag: &str) -> Option<usize> {
    let mut quote: Option<u8> = None;
    for (idx, b) in tag.bytes().enumerate() {
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => quote = Some(b),
            None if b == b'>' => return Some(idx),
            None => {}
        }
    }
    None
}

pub(super) fn standalone_media_from_runs<'a>(
    runs: impl Iterator<Item = (RunStyle, Option<&'a str>, std::borrow::Cow<'a, str>)>,
) -> Option<(String, String)> {
    let mut destination: Option<String> = None;
    let mut alt = String::new();
    let mut image_runs = 0_usize;
    for (style, link_dest, slice) in runs {
        if slice.trim().is_empty() {
            continue;
        }
        if style.contains(RunStyle::SYNTAX) || !style.contains(RunStyle::IMAGE) {
            return None;
        }
        let dest = link_dest?;
        match &destination {
            None => destination = Some(dest.to_owned()),
            Some(seen) if seen != dest => return None,
            Some(_) => {}
        }
        alt.push_str(&slice);
        image_runs += 1;
    }
    let destination = destination?;
    (image_runs > 0 && !destination.is_empty()).then_some((destination, alt))
}

pub(super) fn standalone_media(rope: &Rope, leaf: &Leaf) -> Option<(String, String)> {
    standalone_media_from_runs(leaf.runs.iter().map(|run| {
        (
            run.style,
            run.link.as_ref().map(|link| link.destination.as_str()),
            rope.slice(run.range.clone()),
        )
    }))
}

/// Rejects destinations that must never touch the filesystem: remote URLs, schemes,
/// protocol-relative `//`, backslashes, and NUL bytes. Strips `?query` and `#fragment`.
///
/// Accepts note-relative paths (`./fig.png`, `../assets/fig.svg`) and workspace-root
/// paths (`/assets/fig.png`), both strictly sandboxed inside the workspace by
/// [`MediaFiles::resolve_local_preview`].
#[must_use]
pub(crate) fn local_destination(destination: &str) -> Option<&str> {
    let path = destination.split(['#', '?']).next().unwrap_or(destination);
    if path.is_empty()
        || path.starts_with("//")
        || destination.contains(['\\', '\0'])
        || destination.contains("://")
    {
        return None;
    }
    let head = path.trim_start_matches('/').split('/').next().unwrap_or("");
    if head.is_empty() || head.contains(':') {
        return None;
    }
    Some(path)
}
