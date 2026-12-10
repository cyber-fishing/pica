//! `doc_read_multimodal`: strict document-order multimodal segments (`text`,
//! `image`, `math`, `table`) built directly from Pica's lossless CST.
//!
//! Preserves exact reading order of interleaved prose and images so multimodal
//! LLMs can consume text + diagrams in original sequence without losing layout
//! context or reading outside the workspace sandbox.

use std::fs::File;
use std::io::{BufReader, Read};
use std::ops::Range;
use std::path::{Path, PathBuf};

use pica_buffer::{BufferOffset, Rope, TextSource};
use pica_markdown::cst::{child_of_kind, link_target, text_without_prefixes};
use pica_markdown::{OutlineItem, RedElement, RedNode, SyntaxKind, SyntaxTree, outline};
use pica_workspace::WorkspacePath;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Tool, ToolContext, ToolKind, object_schema, parse_args};
use crate::error::{ErrorCode, ToolError, ToolFailure};
use crate::sections::{Section, locate, range_json, sections};

/// Maximum size of a single embedded image (2 MiB).
const MAX_EMBED_SINGLE_BYTES: u64 = 2 * 1024 * 1024;
/// Maximum cumulative size of embedded images in one response (8 MiB).
const MAX_EMBED_TOTAL_BYTES: u64 = 8 * 1024 * 1024;
/// Maximum header probe window for fast dimension/MIME sniffing (64 KiB).
const HEADER_PROBE_BYTES: usize = 64 * 1024;

pub(super) struct DocReadMultimodal;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    path: String,
    line_range: Option<LineRange>,
    section_slug: Option<String>,
    #[serde(default)]
    embed_images: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LineRange {
    start: u64,
    end: u64,
}

impl Tool for DocReadMultimodal {
    fn name(&self) -> &'static str {
        "doc_read_multimodal"
    }

    fn description(&self) -> &'static str {
        "Read a Markdown document (or one section / line range) as strict document-order \
         multimodal segments (`text`, `image`, `math`, `table`) derived directly from the \
         lossless CST. Each segment preserves exact byte ranges and enclosing heading \
         breadcrumbs; local images are inspected within the workspace sandbox (MIME, pixel \
         dimensions, byte size) and optionally base64-embedded when `embed_images` is true \
         (capped at 2 MiB per image / 8 MiB total)."
    }

    fn input_schema(&self) -> Value {
        object_schema(
            json!({
                "path": { "type": "string", "description": "Workspace-relative document path." },
                "line_range": {
                    "type": "object",
                    "properties": {
                        "start": { "type": "integer", "minimum": 1 },
                        "end": { "type": "integer", "minimum": 1 },
                    },
                    "required": ["start", "end"],
                    "additionalProperties": false,
                },
                "section_slug": { "type": "string", "description": "A slug from doc_outline." },
                "embed_images": {
                    "type": "boolean",
                    "default": false,
                    "description": "Base64-encode local in-workspace images (up to 2 MiB each / 8 MiB total).",
                },
            }),
            &["path"],
        )
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Read
    }

    fn call(&self, ctx: &mut ToolContext<'_>, args: Value) -> Result<Value, ToolError> {
        let args: Args = parse_args(args)?;
        if args.line_range.is_some() && args.section_slug.is_some() {
            return Err(ToolError::InvalidParams(
                "section_slug and line_range are mutually exclusive".to_owned(),
            ));
        }
        if let Some(range) = &args.line_range {
            if range.start == 0 || range.end == 0 {
                return Err(ToolError::InvalidParams("lines are 1-based".to_owned()));
            }
            if range.start > range.end {
                return Err(ToolFailure::new(
                    ErrorCode::InvalidArgument,
                    "line_range.start is after line_range.end",
                )
                .into());
            }
        }
        let opened = ctx.gate.open(&args.path)?;
        let workspace_root = ctx.gate.workspace.root().to_path_buf();
        let document = ctx.gate.session(opened.id)?;
        let text = document.text();
        let syntax = document.syntax();
        let range = match (&args.section_slug, &args.line_range) {
            (Some(slug), _) => locate(document, slug)?.range,
            (None, None) => BufferOffset::ZERO..text.end(),
            (None, Some(lines)) => line_bytes(text, lines),
        };

        let result = extract_multimodal_document(
            &workspace_root,
            &opened.path,
            text,
            syntax,
            range.clone(),
            args.embed_images,
        );

        Ok(json!({
            "path": opened.path.as_str(),
            "revision": opened.revision.get(),
            "range": range_json(&range),
            "total_lines": text.line_count(),
            "segment_count": result.segments.len(),
            "image_count": result.image_count,
            "embedded_image_count": result.embedded_image_count,
            "segments": result.segments,
        }))
    }
}

/// Extracted multimodal document summary.
pub(crate) struct MultimodalOutput {
    pub(crate) segments: Vec<Value>,
    pub(crate) image_count: usize,
    pub(crate) embedded_image_count: usize,
}

/// A raw image occurrence found in the CST in exact document byte order.
#[derive(Clone, Debug)]
pub(crate) struct RawImageRef {
    pub(crate) range: Range<BufferOffset>,
    pub(crate) alt: String,
    pub(crate) title: Option<String>,
    pub(crate) src: String,
}

/// Computes the ordered ancestor heading chain `(level, title, slug)` enclosing `offset`.
pub(crate) fn heading_chain_at<'a>(
    items: &'a [OutlineItem],
    secs: &[Section],
    offset: BufferOffset,
) -> Vec<&'a OutlineItem> {
    let mut chain: Vec<&OutlineItem> = Vec::new();
    for (item, sec) in items.iter().zip(secs) {
        if item.range.start <= offset && offset < sec.range.end {
            while let Some(last) = chain.last() {
                if last.level >= item.level {
                    chain.pop();
                } else {
                    break;
                }
            }
            chain.push(item);
        }
    }
    chain
}

/// Human-readable block classification for a top-level CST node.
pub(crate) fn block_kind_label(kind: SyntaxKind) -> &'static str {
    match kind {
        SyntaxKind::Heading => "heading",
        SyntaxKind::Paragraph => "paragraph",
        SyntaxKind::List | SyntaxKind::ListItem => "list",
        SyntaxKind::Table => "table",
        SyntaxKind::FencedCodeBlock | SyntaxKind::IndentedCodeBlock => "code_block",
        SyntaxKind::BlockQuote => "quote",
        SyntaxKind::Callout => "callout",
        SyntaxKind::MathBlock => "math_block",
        SyntaxKind::FootnoteDefinition => "footnote",
        SyntaxKind::Frontmatter => "frontmatter",
        SyntaxKind::HtmlBlock => "html_block",
        SyntaxKind::ThematicBreak => "thematic_break",
        SyntaxKind::LinkReferenceDefinition => "link_definition",
        SyntaxKind::BlankLines => "blank",
        _ => "block",
    }
}

/// Extracts all images (`![alt](src)` and `<img ...>`) inside `range` in strict
/// document byte order, resolving metadata against `workspace_root`.
pub(crate) fn extract_images_in_range(
    workspace_root: &Path,
    doc_path: &WorkspacePath,
    text: &Rope,
    syntax: &SyntaxTree,
    range: Range<BufferOffset>,
) -> Vec<Value> {
    let mut raw = Vec::new();
    for block in syntax.root().child_nodes() {
        let br = block.range();
        if br.end <= range.start || br.start >= range.end {
            continue;
        }
        collect_images_in_node(text, syntax, &block, &range, &mut raw);
    }
    raw.sort_by_key(|img| img.range.start.get());
    let mut embed_budget = 0_u64;
    raw.into_iter()
        .map(|img| {
            inspect_image_json(
                workspace_root,
                doc_path,
                &img,
                None,
                false,
                &mut embed_budget,
            )
        })
        .collect()
}

/// Builds strict document-order multimodal segments for `range`.
pub(crate) fn extract_multimodal_document(
    workspace_root: &Path,
    doc_path: &WorkspacePath,
    text: &Rope,
    syntax: &SyntaxTree,
    range: Range<BufferOffset>,
    embed_images: bool,
) -> MultimodalOutput {
    let headings = outline(syntax, text);
    let secs = sections(&headings, text.end());

    let mut segments: Vec<Value> = Vec::new();
    let mut image_count = 0_usize;
    let mut embedded_image_count = 0_usize;
    let mut embed_budget = if embed_images {
        MAX_EMBED_TOTAL_BYTES
    } else {
        0
    };

    // Pending text coalescer: keeps contiguous prose inside one heading_path merged.
    let mut pending_text_range: Option<Range<BufferOffset>> = None;
    let mut pending_heading_path: Vec<String> = Vec::new();

    let flush_text = |segments: &mut Vec<Value>,
                      pending_range: &mut Option<Range<BufferOffset>>,
                      pending_path: &mut Vec<String>| {
        if let Some(r) = pending_range.take() {
            let slice = text.slice(r.clone()).to_string();
            if !slice.trim().is_empty() {
                segments.push(json!({
                    "kind": "text",
                    "range": range_json(&r),
                    "heading_path": pending_path.clone(),
                    "markdown": slice,
                }));
            }
        }
    };

    let push_text_range = |segments: &mut Vec<Value>,
                           pending_range: &mut Option<Range<BufferOffset>>,
                           pending_path: &mut Vec<String>,
                           r: Range<BufferOffset>,
                           heading_path: &[String]| {
        if r.start >= r.end {
            return;
        }
        let slice = text.slice(r.clone());
        if slice.trim().is_empty() && pending_range.is_none() {
            return;
        }
        if let Some(cur) = pending_range.as_mut()
            && pending_path.as_slice() == heading_path
            && cur.end <= r.start
        {
            cur.end = r.end;
            return;
        }
        flush_text(segments, pending_range, pending_path);
        if !slice.trim().is_empty() {
            *pending_range = Some(r);
            *pending_path = heading_path.to_vec();
        }
    };

    for block in syntax.root().child_nodes() {
        let br = block.range();
        if br.end <= range.start || br.start >= range.end {
            continue;
        }
        if block.kind() == SyntaxKind::BlankLines {
            continue;
        }
        let clipped_start = br.start.max(range.start);
        let clipped_end = br.end.min(range.end);
        if clipped_start >= clipped_end {
            continue;
        }
        let heading_path: Vec<String> = heading_chain_at(&headings, &secs, clipped_start)
            .into_iter()
            .map(|h| h.title.clone())
            .collect();

        match block.kind() {
            SyntaxKind::MathBlock => {
                flush_text(
                    &mut segments,
                    &mut pending_text_range,
                    &mut pending_heading_path,
                );
                let raw = text.slice(clipped_start..clipped_end).to_string();
                let latex = child_of_kind(&block, SyntaxKind::MathBody)
                    .map(|body| text_without_prefixes(text, &body).trim().to_owned())
                    .unwrap_or_else(|| {
                        raw.trim()
                            .strip_prefix("$$")
                            .and_then(|s| s.strip_suffix("$$"))
                            .unwrap_or(raw.as_str())
                            .trim()
                            .to_owned()
                    });
                segments.push(json!({
                    "kind": "math",
                    "display": true,
                    "range": range_json(&(clipped_start..clipped_end)),
                    "heading_path": heading_path,
                    "latex": latex,
                }));
            }
            SyntaxKind::Table => {
                flush_text(
                    &mut segments,
                    &mut pending_text_range,
                    &mut pending_heading_path,
                );
                let (headers, rows) = extract_table_cells(text, &block);
                let mut table_imgs_raw = Vec::new();
                collect_images_in_node(
                    text,
                    syntax,
                    &block,
                    &(clipped_start..clipped_end),
                    &mut table_imgs_raw,
                );
                table_imgs_raw.sort_by_key(|i| i.range.start.get());
                let mut table_imgs = Vec::new();
                for img in table_imgs_raw {
                    let v = inspect_image_json(
                        workspace_root,
                        doc_path,
                        &img,
                        Some(&heading_path),
                        embed_images,
                        &mut embed_budget,
                    );
                    image_count += 1;
                    if v.get("embedded").and_then(Value::as_bool) == Some(true) {
                        embedded_image_count += 1;
                    }
                    table_imgs.push(v);
                }
                segments.push(json!({
                    "kind": "table",
                    "range": range_json(&(clipped_start..clipped_end)),
                    "heading_path": heading_path,
                    "headers": headers,
                    "rows": rows,
                    "markdown": text.slice(clipped_start..clipped_end).to_string(),
                    "images": table_imgs,
                }));
            }
            _ => {
                let mut imgs = Vec::new();
                collect_images_in_node(
                    text,
                    syntax,
                    &block,
                    &(clipped_start..clipped_end),
                    &mut imgs,
                );
                if imgs.is_empty() {
                    push_text_range(
                        &mut segments,
                        &mut pending_text_range,
                        &mut pending_heading_path,
                        clipped_start..clipped_end,
                        &heading_path,
                    );
                } else {
                    imgs.sort_by_key(|i| i.range.start.get());
                    let mut cursor = clipped_start;
                    for img in imgs {
                        let img_start = img.range.start.max(clipped_start);
                        let img_end = img.range.end.min(clipped_end);
                        if img_start > cursor {
                            push_text_range(
                                &mut segments,
                                &mut pending_text_range,
                                &mut pending_heading_path,
                                cursor..img_start,
                                &heading_path,
                            );
                        }
                        flush_text(
                            &mut segments,
                            &mut pending_text_range,
                            &mut pending_heading_path,
                        );
                        let seg = inspect_image_json(
                            workspace_root,
                            doc_path,
                            &img,
                            Some(&heading_path),
                            embed_images,
                            &mut embed_budget,
                        );
                        image_count += 1;
                        if seg.get("embedded").and_then(Value::as_bool) == Some(true) {
                            embedded_image_count += 1;
                        }
                        segments.push(seg);
                        cursor = cursor.max(img_end);
                    }
                    if cursor < clipped_end {
                        push_text_range(
                            &mut segments,
                            &mut pending_text_range,
                            &mut pending_heading_path,
                            cursor..clipped_end,
                            &heading_path,
                        );
                    }
                }
            }
        }
    }

    flush_text(
        &mut segments,
        &mut pending_text_range,
        &mut pending_heading_path,
    );
    MultimodalOutput {
        segments,
        image_count,
        embedded_image_count,
    }
}

fn extract_table_cells(text: &Rope, table: &RedNode) -> (Vec<String>, Vec<Vec<String>>) {
    let mut headers = Vec::new();
    let mut rows = Vec::new();
    for child in table.child_nodes() {
        match child.kind() {
            SyntaxKind::TableHeaderRow => {
                headers = child
                    .child_nodes()
                    .filter(|c| c.kind() == SyntaxKind::TableCell)
                    .map(|cell| text_without_prefixes(text, &cell).trim().to_owned())
                    .collect();
            }
            SyntaxKind::TableBodyRow => {
                let row: Vec<String> = child
                    .child_nodes()
                    .filter(|c| c.kind() == SyntaxKind::TableCell)
                    .map(|cell| text_without_prefixes(text, &cell).trim().to_owned())
                    .collect();
                rows.push(row);
            }
            _ => {}
        }
    }
    (headers, rows)
}

fn collect_images_in_node(
    text: &Rope,
    syntax: &SyntaxTree,
    node: &RedNode,
    clip: &Range<BufferOffset>,
    out: &mut Vec<RawImageRef>,
) {
    let nr = node.range();
    if nr.end <= clip.start || nr.start >= clip.end {
        return;
    }
    let effective = if node.kind() == SyntaxKind::InlineContent {
        syntax.inline(text, node)
    } else {
        node.clone()
    };
    match effective.kind() {
        SyntaxKind::Image => {
            if let Some(target) = link_target(text, syntax, &effective)
                && !target.destination.is_empty()
            {
                let alt = child_of_kind(&effective, SyntaxKind::LinkText)
                    .map(|lt| {
                        let s = text_without_prefixes(text, &lt);
                        s.strip_prefix('[')
                            .and_then(|x| x.strip_suffix(']'))
                            .unwrap_or(&s)
                            .trim()
                            .to_owned()
                    })
                    .unwrap_or_default();
                out.push(RawImageRef {
                    range: effective.range(),
                    alt,
                    title: target.title,
                    src: target.destination,
                });
            }
            return;
        }
        SyntaxKind::InlineHtml | SyntaxKind::HtmlBlock => {
            let raw = text.slice(effective.range()).to_string();
            let base = effective.range().start.get();
            for (rel_start, rel_end, src, alt, title) in scan_html_img_tags(&raw) {
                out.push(RawImageRef {
                    range: BufferOffset::new(base + rel_start)..BufferOffset::new(base + rel_end),
                    alt,
                    title,
                    src,
                });
            }
            return;
        }
        SyntaxKind::FencedCodeBlock
        | SyntaxKind::IndentedCodeBlock
        | SyntaxKind::CodeSpan
        | SyntaxKind::MathBlock
        | SyntaxKind::InlineMath => return,
        _ => {}
    }
    for child in effective.children() {
        if let RedElement::Node(child_node) = child {
            collect_images_in_node(text, syntax, &child_node, clip, out);
        }
    }
}

/// Scans an HTML fragment (inline tag or `HtmlBlock`) for `<img ...>` elements in
/// ascending byte order without regex, returning `(rel_start, rel_end, src, alt, title)`.
fn scan_html_img_tags(raw: &str) -> Vec<(usize, usize, String, String, Option<String>)> {
    let bytes = raw.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            let start = i;
            i += 1;
            let mut in_quote: Option<u8> = None;
            while i < bytes.len() {
                let b = bytes[i];
                if let Some(q) = in_quote {
                    if b == q {
                        in_quote = None;
                    }
                } else if b == b'"' || b == b'\'' {
                    in_quote = Some(b);
                } else if b == b'>' {
                    let end = i + 1;
                    if let Some((src, alt, title)) = parse_html_img_tag(&raw[start..end]) {
                        out.push((start, end, src, alt, title));
                    }
                    i = end;
                    break;
                }
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    out
}

/// Parses an HTML `<img ...>` tag without regex, returning `(src, alt, title)`.
fn parse_html_img_tag(raw: &str) -> Option<(String, String, Option<String>)> {
    let trimmed = raw.trim();
    if !trimmed.starts_with('<') || !trimmed.ends_with('>') {
        return None;
    }
    let inner = trimmed[1..trimmed.len() - 1].trim();
    let rest = inner
        .get(..3)
        .filter(|prefix| prefix.eq_ignore_ascii_case("img"))
        .and_then(|_| inner.get(3..))?;
    if !rest.is_empty() && !rest.starts_with(|c: char| c.is_ascii_whitespace() || c == '/') {
        return None;
    }
    let bytes = rest.as_bytes();
    let mut i = 0;
    let mut src = None;
    let mut alt = String::new();
    let mut title = None;

    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        let name_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'/'
        {
            i += 1;
        }
        if i == name_start {
            break;
        }
        let attr_name = &rest[name_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let value = if bytes[i] == b'"' || bytes[i] == b'\'' {
            let quote = bytes[i];
            i += 1;
            let val_start = i;
            while i < bytes.len() && bytes[i] != quote {
                i += 1;
            }
            let val = &rest[val_start..i];
            if i < bytes.len() {
                i += 1;
            }
            val
        } else {
            let val_start = i;
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'/' {
                i += 1;
            }
            &rest[val_start..i]
        };
        if attr_name.eq_ignore_ascii_case("src") && !value.is_empty() {
            src = Some(value.to_owned());
        } else if attr_name.eq_ignore_ascii_case("alt") {
            alt = value.to_owned();
        } else if attr_name.eq_ignore_ascii_case("title") && !value.is_empty() {
            title = Some(value.to_owned());
        }
    }
    src.map(|s| (s, alt, title))
}

fn is_external_uri(src: &str) -> bool {
    let lower = src.trim().to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("data:")
        || lower.starts_with("mailto:")
        || lower.starts_with("//")
}

/// Resolves a local image reference safely inside `workspace_root`.
fn resolve_sandboxed_image(
    workspace_root: &Path,
    doc_path: &WorkspacePath,
    src: &str,
) -> Result<(PathBuf, String), bool> {
    let cleaned = src.split(['?', '#']).next().unwrap_or(src).trim();
    if cleaned.is_empty() {
        return Err(false);
    }
    let decoded = percent_decode_path(cleaned);
    let candidate = if let Some(rel) = decoded.strip_prefix('/') {
        workspace_root.join(rel)
    } else {
        let base_dir = Path::new(doc_path.as_str())
            .parent()
            .map(|p| workspace_root.join(p))
            .unwrap_or_else(|| workspace_root.to_path_buf());
        base_dir.join(&decoded)
    };
    let canonical_root =
        std::fs::canonicalize(workspace_root).unwrap_or_else(|_| workspace_root.to_path_buf());
    let Ok(canonical_target) = std::fs::canonicalize(&candidate) else {
        // Distinguish path traversal attempt from ordinary missing in-workspace asset.
        let escaped =
            decoded.starts_with("..") || decoded.contains("/../") || decoded.contains("\\..\\");
        return Err(!escaped);
    };
    if !canonical_target.starts_with(&canonical_root) {
        return Err(false);
    }
    let rel = canonical_target
        .strip_prefix(&canonical_root)
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| cleaned.to_owned());
    Ok((canonical_target, rel))
}

fn percent_decode_path(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| raw.to_owned())
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn inspect_image_json(
    workspace_root: &Path,
    doc_path: &WorkspacePath,
    img: &RawImageRef,
    heading_path: Option<&[String]>,
    embed_images: bool,
    embed_budget: &mut u64,
) -> Value {
    let external = is_external_uri(&img.src);
    let mut obj = serde_json::Map::new();
    obj.insert("kind".to_owned(), json!("image"));
    obj.insert("range".to_owned(), range_json(&img.range));
    if let Some(hp) = heading_path {
        obj.insert("heading_path".to_owned(), json!(hp));
    }
    obj.insert("alt".to_owned(), json!(img.alt));
    if let Some(title) = &img.title {
        obj.insert("title".to_owned(), json!(title));
    }
    obj.insert("src".to_owned(), json!(img.src));
    obj.insert("external".to_owned(), json!(external));

    if external {
        obj.insert("sandboxed".to_owned(), json!(true));
        obj.insert("exists".to_owned(), json!(false));
        obj.insert("embedded".to_owned(), json!(false));
        return Value::Object(obj);
    }

    match resolve_sandboxed_image(workspace_root, doc_path, &img.src) {
        Ok((abs_path, rel_path)) => {
            obj.insert("sandboxed".to_owned(), json!(true));
            obj.insert("resolved_path".to_owned(), json!(rel_path));
            obj.insert(
                "absolute_path".to_owned(),
                json!(abs_path.to_string_lossy().as_ref()),
            );
            match File::open(&abs_path).and_then(|f| Ok((f.metadata()?, f))) {
                Ok((meta, file)) if meta.is_file() => {
                    let byte_len = meta.len();
                    obj.insert("exists".to_owned(), json!(true));
                    obj.insert("bytes".to_owned(), json!(byte_len));
                    let mut reader = BufReader::new(file);
                    let mut header = vec![0_u8; HEADER_PROBE_BYTES.min(byte_len as usize)];
                    let n = reader.read(&mut header).unwrap_or(0);
                    header.truncate(n);
                    let (mime, dims) = sniff_image_header(&header, &abs_path);
                    if let Some(m) = mime {
                        obj.insert("mime".to_owned(), json!(m));
                    }
                    if let Some((w, h)) = dims {
                        obj.insert("width".to_owned(), json!(w));
                        obj.insert("height".to_owned(), json!(h));
                    }
                    if embed_images {
                        if byte_len <= MAX_EMBED_SINGLE_BYTES && byte_len <= *embed_budget {
                            if let Ok(all_bytes) = std::fs::read(&abs_path) {
                                *embed_budget = embed_budget.saturating_sub(byte_len);
                                obj.insert("embedded".to_owned(), json!(true));
                                obj.insert(
                                    "data_base64".to_owned(),
                                    json!(encode_base64(&all_bytes)),
                                );
                            } else {
                                obj.insert("embedded".to_owned(), json!(false));
                            }
                        } else {
                            obj.insert("embedded".to_owned(), json!(false));
                            obj.insert("embed_skipped_reason".to_owned(), json!("exceeds_limit"));
                        }
                    } else {
                        obj.insert("embedded".to_owned(), json!(false));
                    }
                }
                _ => {
                    obj.insert("exists".to_owned(), json!(false));
                    obj.insert("embedded".to_owned(), json!(false));
                }
            }
        }
        Err(sandboxed) => {
            obj.insert("sandboxed".to_owned(), json!(sandboxed));
            obj.insert("exists".to_owned(), json!(false));
            obj.insert("embedded".to_owned(), json!(false));
        }
    }
    Value::Object(obj)
}

/// Fast pure-Rust header-only MIME + pixel dimension sniffer (no bitmap decoding).
fn sniff_image_header(bytes: &[u8], path: &Path) -> (Option<&'static str>, Option<(u32, u32)>) {
    // PNG: 8-byte signature + IHDR chunk (width @ 16..20, height @ 20..24)
    if bytes.len() >= 24 && bytes[0..8] == [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A] {
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        return (Some("image/png"), Some((w, h)));
    }
    // GIF: "GIF87a" or "GIF89a" (width @ 6..8, height @ 8..10 LE)
    if bytes.len() >= 10 && (&bytes[0..6] == b"GIF87a" || &bytes[0..6] == b"GIF89a") {
        let w = u32::from(u16::from_le_bytes([bytes[6], bytes[7]]));
        let h = u32::from(u16::from_le_bytes([bytes[8], bytes[9]]));
        return (Some("image/gif"), Some((w, h)));
    }
    // BMP: "BM" (width @ 18..22, height @ 22..26 signed LE)
    if bytes.len() >= 26 && &bytes[0..2] == b"BM" {
        let w = i32::from_le_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]).unsigned_abs();
        let h = i32::from_le_bytes([bytes[22], bytes[23], bytes[24], bytes[25]]).unsigned_abs();
        return (Some("image/bmp"), Some((w, h)));
    }
    // WebP: "RIFF" ... "WEBP"
    if bytes.len() >= 30 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        let dims = match &bytes[12..16] {
            b"VP8X" => {
                let w = 1
                    + (u32::from(bytes[24])
                        | (u32::from(bytes[25]) << 8)
                        | (u32::from(bytes[26]) << 16));
                let h = 1
                    + (u32::from(bytes[27])
                        | (u32::from(bytes[28]) << 8)
                        | (u32::from(bytes[29]) << 16));
                Some((w, h))
            }
            b"VP8 " if bytes.len() >= 30 => {
                let w = u32::from(u16::from_le_bytes([bytes[26], bytes[27]]) & 0x3FFF);
                let h = u32::from(u16::from_le_bytes([bytes[28], bytes[29]]) & 0x3FFF);
                Some((w, h))
            }
            b"VP8L" if bytes.len() >= 25 => {
                let bits = u32::from_le_bytes([bytes[21], bytes[22], bytes[23], bytes[24]]);
                let w = (bits & 0x3FFF) + 1;
                let h = ((bits >> 14) & 0x3FFF) + 1;
                Some((w, h))
            }
            _ => None,
        };
        return (Some("image/webp"), dims);
    }
    // JPEG: SOI (FF D8) + walk markers to SOF0..SOF3 / SOF5..SOF7 / SOF9..SOF11 / SOF13..SOF15
    if bytes.len() >= 4 && bytes[0] == 0xFF && bytes[1] == 0xD8 {
        let mut i = 2;
        while i + 3 < bytes.len() {
            if bytes[i] != 0xFF {
                i += 1;
                continue;
            }
            while i < bytes.len() && bytes[i] == 0xFF {
                i += 1;
            }
            if i >= bytes.len() {
                break;
            }
            let marker = bytes[i];
            i += 1;
            if marker == 0xD9 || marker == 0xDA {
                break;
            }
            if matches!(marker, 0x01 | 0xD0..=0xD7) {
                continue;
            }
            if i + 2 > bytes.len() {
                break;
            }
            let seg_len = usize::from(u16::from_be_bytes([bytes[i], bytes[i + 1]]));
            if seg_len < 2 || i + seg_len > bytes.len() {
                break;
            }
            let is_sof = matches!(
                marker,
                0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
            );
            if is_sof && seg_len >= 7 {
                let h = u32::from(u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]));
                let w = u32::from(u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]));
                return (Some("image/jpeg"), Some((w, h)));
            }
            i += seg_len;
        }
        return (Some("image/jpeg"), None);
    }
    // SVG text detection
    if let Ok(head) = std::str::from_utf8(bytes) {
        let trimmed = head.trim_start_matches('\u{feff}').trim_start();
        if trimmed.starts_with("<svg") || trimmed.contains("<svg") {
            return (Some("image/svg+xml"), None);
        }
    }
    // Extension fallback
    let ext_mime = path.extension().and_then(|e| e.to_str()).and_then(|e| {
        match e.to_ascii_lowercase().as_str() {
            "png" => Some("image/png"),
            "jpg" | "jpeg" => Some("image/jpeg"),
            "gif" => Some("image/gif"),
            "webp" => Some("image/webp"),
            "bmp" => Some("image/bmp"),
            "svg" => Some("image/svg+xml"),
            "avif" => Some("image/avif"),
            _ => None,
        }
    });
    (ext_mime, None)
}

/// Pure-Rust RFC 4648 base64 encoder.
fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn line_bytes(text: &Rope, lines: &LineRange) -> Range<BufferOffset> {
    let row_start = |row: u64| {
        u32::try_from(row)
            .ok()
            .and_then(|row| text.line_range(row))
            .map(|range| range.start)
    };
    let Some(start) = row_start(lines.start.saturating_sub(1)) else {
        return text.end()..text.end();
    };
    let end = row_start(lines.end).unwrap_or_else(|| text.end());
    start..end
}

#[cfg(test)]
mod utf8_tests {
    use super::parse_html_img_tag;

    #[test]
    fn parse_html_img_tag_handles_multibyte_utf8_and_mixed_case_safely() {
        assert_eq!(parse_html_img_tag("<a中>"), None);
        assert_eq!(parse_html_img_tag("<中>"), None);
        assert_eq!(parse_html_img_tag("<img中>"), None);
        assert_eq!(
            parse_html_img_tag("<ImG src=\"pic.png\" alt=\"图\" title='标题'>"),
            Some((
                "pic.png".to_owned(),
                "图".to_owned(),
                Some("标题".to_owned())
            ))
        );
    }
}
