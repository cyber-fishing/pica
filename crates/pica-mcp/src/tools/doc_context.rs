//! `doc_context`: active section, surrounding context blocks/sections, and
//! referenced local images in strict CST document reading order.

use std::ops::Range;

use pica_buffer::{BufferOffset, Rope, TextSource};
use pica_editor::frontmatter_metadata;
use pica_markdown::{OutlineItem, SyntaxKind, outline};
use serde::Deserialize;
use serde_json::{Value, json};

use super::doc_read_multimodal::{
    block_kind_label, extract_images_in_range, extract_multimodal_document, heading_chain_at,
};
use super::{Tool, ToolContext, ToolKind, object_schema, parse_args};
use crate::error::{ErrorCode, ToolError, ToolFailure};
use crate::sections::{Section, locate, range_json, sections};

const DEFAULT_WINDOW_BLOCKS: usize = 2;
const MAX_WINDOW_BLOCKS: usize = 10;

pub(super) struct DocContext;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    path: Option<String>,
    section_slug: Option<String>,
    line: Option<u64>,
    window: Option<usize>,
    #[serde(default)]
    embed_images: bool,
}

impl Tool for DocContext {
    fn name(&self) -> &'static str {
        "doc_context"
    }

    fn description(&self) -> &'static str {
        "Return the active section, surrounding context (adjacent sections and nearby blocks), \
         and referenced local images in exact CST document reading order. When `path` is omitted \
         in live mode, targets the desktop editor's currently active document and caret line."
    }

    fn input_schema(&self) -> Value {
        object_schema(
            json!({
                "path": {
                    "type": "string",
                    "description": "Workspace-relative Markdown path (optional when live desktop has an active document)."
                },
                "section_slug": {
                    "type": "string",
                    "description": "Heading slug from doc_outline (mutually exclusive with line)."
                },
                "line": {
                    "type": "integer",
                    "minimum": 1,
                    "description": "1-based line number to resolve the enclosing section (mutually exclusive with section_slug)."
                },
                "window": {
                    "type": "integer",
                    "minimum": 0,
                    "maximum": MAX_WINDOW_BLOCKS,
                    "default": DEFAULT_WINDOW_BLOCKS,
                    "description": "Number of top-level blocks to include immediately before and after the active section."
                },
                "embed_images": {
                    "type": "boolean",
                    "default": false,
                    "description": "Base64-encode local in-workspace images inside multimodal segments."
                },
            }),
            &[],
        )
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Read
    }

    fn call(&self, ctx: &mut ToolContext<'_>, args: Value) -> Result<Value, ToolError> {
        let args: Args = parse_args(args)?;
        if args.section_slug.is_some() && args.line.is_some() {
            return Err(ToolError::InvalidParams(
                "section_slug and line are mutually exclusive".to_owned(),
            ));
        }
        if args.line == Some(0) {
            return Err(ToolError::InvalidParams("line is 1-based".to_owned()));
        }
        let window = args
            .window
            .unwrap_or(DEFAULT_WINDOW_BLOCKS)
            .min(MAX_WINDOW_BLOCKS);

        let (target_path, live_cursor_line) = resolve_path_and_cursor(&args, ctx.editor_context)?;
        let opened = ctx.gate.open(&target_path)?;
        let workspace_root = ctx.gate.workspace.root().to_path_buf();
        let document = ctx.gate.session(opened.id)?;
        let text = document.text();
        let syntax = document.syntax();
        let headings = outline(syntax, text);
        let secs = sections(&headings, text.end());
        let frontmatter = frontmatter_metadata(syntax, text);

        // Resolve target section range and metadata.
        let (sec_index, active_range, active_title, active_slug, active_level, heading_path) =
            if let Some(slug) = args.section_slug.as_deref() {
                let sec = locate(document, slug)?;
                let idx = headings.iter().position(|h| h.slug == slug).unwrap_or(0);
                let item = &headings[idx];
                let hp: Vec<String> = heading_chain_at(&headings, &secs, item.range.start)
                    .into_iter()
                    .map(|h| h.title.clone())
                    .collect();
                (
                    Some(idx),
                    sec.range,
                    Some(item.title.clone()),
                    Some(item.slug.clone()),
                    Some(item.level),
                    hp,
                )
            } else if let Some(line_num) = args.line.or(live_cursor_line) {
                let offset = line_start_offset(text, line_num);
                resolve_section_at_offset(text, &headings, &secs, offset)
            } else if let (Some(first_h), Some(first_s)) = (headings.first(), secs.first()) {
                (
                    Some(0),
                    first_s.range.clone(),
                    Some(first_h.title.clone()),
                    Some(first_h.slug.clone()),
                    Some(first_h.level),
                    vec![first_h.title.clone()],
                )
            } else {
                (
                    None,
                    BufferOffset::ZERO..text.end(),
                    None,
                    None,
                    None,
                    Vec::new(),
                )
            };

        let start_line = line_of_offset(text, active_range.start);
        let end_line = if active_range.end > active_range.start {
            line_of_offset(text, active_range.end.saturating_sub(1))
        } else {
            start_line
        };

        let multimodal = extract_multimodal_document(
            &workspace_root,
            &opened.path,
            text,
            syntax,
            active_range.clone(),
            args.embed_images,
        );
        let images = extract_images_in_range(
            &workspace_root,
            &opened.path,
            text,
            syntax,
            active_range.clone(),
        );

        let previous_section = sec_index
            .and_then(|idx| idx.checked_sub(1))
            .map(|idx| section_summary_json(text, &headings[idx], &secs[idx]));
        let next_section = sec_index.and_then(|idx| {
            // Next heading starting at or after active_range.end
            headings
                .iter()
                .enumerate()
                .skip(idx + 1)
                .find(|(_, h)| h.range.start >= active_range.end)
                .map(|(next_idx, _)| {
                    section_summary_json(text, &headings[next_idx], &secs[next_idx])
                })
        });

        let (before_blocks, after_blocks) =
            collect_surrounding_blocks(text, syntax, &active_range, window);

        let outline_json: Vec<Value> = headings
            .iter()
            .map(|h| {
                json!({
                    "level": h.level,
                    "title": h.title,
                    "slug": h.slug,
                    "start_line": line_of_offset(text, h.range.start),
                })
            })
            .collect();

        Ok(json!({
            "path": opened.path.as_str(),
            "revision": opened.revision.get(),
            "total_lines": text.line_count(),
            "frontmatter": frontmatter,
            "active_section": {
                "title": active_title,
                "slug": active_slug,
                "level": active_level,
                "heading_path": heading_path,
                "range": range_json(&active_range),
                "start_line": start_line,
                "end_line": end_line,
                "markdown": text.slice(active_range.clone()).to_string(),
            },
            "surrounding": {
                "previous_section": previous_section,
                "next_section": next_section,
                "before_blocks": before_blocks,
                "after_blocks": after_blocks,
            },
            "segment_count": multimodal.segments.len(),
            "image_count": images.len(),
            "embedded_image_count": multimodal.embedded_image_count,
            "segments": multimodal.segments,
            "images": images,
            "outline": outline_json,
        }))
    }
}

fn resolve_path_and_cursor(
    args: &Args,
    editor_context: &Option<Value>,
) -> Result<(String, Option<u64>), ToolError> {
    if let Some(path) = &args.path {
        let cursor_line = editor_context
            .as_ref()
            .filter(|ctx| ctx.get("path").and_then(Value::as_str) == Some(path.as_str()))
            .and_then(extract_cursor_line);
        return Ok((path.clone(), cursor_line));
    }
    if let Some(ctx) = editor_context
        && let Some(path) = ctx.get("path").and_then(Value::as_str)
    {
        return Ok((path.to_owned(), extract_cursor_line(ctx)));
    }
    Err(ToolFailure::new(
        ErrorCode::InvalidArgument,
        "path is required when no live editor document is active",
    )
    .into())
}

fn extract_cursor_line(ctx: &Value) -> Option<u64> {
    ctx.pointer("/cursor/line")
        .and_then(Value::as_u64)
        .or_else(|| ctx.get("line").and_then(Value::as_u64))
        .filter(|&line| line >= 1)
}

fn line_start_offset(text: &Rope, line_1based: u64) -> BufferOffset {
    let total = text.line_count();
    if total == 0 {
        return BufferOffset::ZERO;
    }
    let last_row = u32::try_from(total.saturating_sub(1)).unwrap_or(u32::MAX);
    let row = u32::try_from(line_1based.saturating_sub(1))
        .unwrap_or(u32::MAX)
        .min(last_row);
    text.line_range(row)
        .map_or(BufferOffset::ZERO, |range| range.start)
}

fn line_of_offset(text: &Rope, offset: BufferOffset) -> u64 {
    u64::from(text.offset_to_point(offset).row).saturating_add(1)
}

#[allow(clippy::type_complexity)]
fn resolve_section_at_offset(
    text: &Rope,
    headings: &[OutlineItem],
    secs: &[Section],
    offset: BufferOffset,
) -> (
    Option<usize>,
    Range<BufferOffset>,
    Option<String>,
    Option<String>,
    Option<u8>,
    Vec<String>,
) {
    let found = headings
        .iter()
        .zip(secs)
        .enumerate()
        .rfind(|(_, (h, s))| h.range.start <= offset && offset < s.range.end);
    if let Some((idx, (h, s))) = found {
        let hp: Vec<String> = heading_chain_at(headings, secs, offset)
            .into_iter()
            .map(|item| item.title.clone())
            .collect();
        return (
            Some(idx),
            s.range.clone(),
            Some(h.title.clone()),
            Some(h.slug.clone()),
            Some(h.level),
            hp,
        );
    }
    // Before the first heading (preamble) or document without headings.
    let end = headings
        .first()
        .map_or_else(|| text.end(), |first| first.range.start);
    (None, BufferOffset::ZERO..end, None, None, None, Vec::new())
}

fn section_summary_json(text: &Rope, item: &OutlineItem, sec: &Section) -> Value {
    let start_line = line_of_offset(text, sec.range.start);
    let end_line = if sec.range.end > sec.range.start {
        line_of_offset(text, sec.range.end.saturating_sub(1))
    } else {
        start_line
    };
    json!({
        "title": item.title,
        "slug": item.slug,
        "level": item.level,
        "start_line": start_line,
        "end_line": end_line,
        "range": range_json(&sec.range),
    })
}

fn collect_surrounding_blocks(
    text: &Rope,
    syntax: &pica_markdown::SyntaxTree,
    active_range: &Range<BufferOffset>,
    window: usize,
) -> (Vec<Value>, Vec<Value>) {
    if window == 0 {
        return (Vec::new(), Vec::new());
    }
    let mut before = Vec::new();
    let mut after = Vec::new();
    for block in syntax.root().child_nodes() {
        if matches!(block.kind(), SyntaxKind::BlankLines) {
            continue;
        }
        let br = block.range();
        if br.end <= active_range.start {
            before.push(block_json(text, block.kind(), &br));
        } else if br.start >= active_range.end && after.len() < window {
            after.push(block_json(text, block.kind(), &br));
        }
    }
    if before.len() > window {
        before.drain(..before.len() - window);
    }
    (before, after)
}

fn block_json(text: &Rope, kind: SyntaxKind, range: &Range<BufferOffset>) -> Value {
    json!({
        "kind": block_kind_label(kind),
        "start_line": line_of_offset(text, range.start),
        "range": range_json(range),
        "markdown": text.slice(range.clone()).to_string(),
    })
}
