//! `doc_read`: the in-memory text of a document, whole, by line range or by
//! heading section.

use std::ops::Range;

use pica_buffer::{BufferOffset, Rope, TextSource};
use pica_markdown::{BlockIndex, BlockRefResolution, format_path};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{MAX_READ_BYTES, Tool, ToolContext, ToolKind, parse_args};
use crate::error::{ErrorCode, ToolError, ToolFailure};
use crate::sections::{blocks_json, locate};

pub(super) struct DocRead;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    path: String,
    line_range: Option<LineRange>,
    section_slug: Option<String>,
    block_ref: Option<String>,
    byte_offset: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LineRange {
    start: u64,
    end: u64,
}

impl Tool for DocRead {
    fn name(&self) -> &'static str {
        "doc_read"
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Read
    }

    fn call(&self, ctx: &mut ToolContext<'_>, args: Value) -> Result<Value, ToolError> {
        let args: Args = parse_args(args)?;
        let selector_count = usize::from(args.line_range.is_some())
            + usize::from(args.section_slug.is_some())
            + usize::from(args.block_ref.is_some());
        if selector_count > 1 {
            return Err(ToolError::InvalidParams(
                "section_slug, line_range, and block_ref are mutually exclusive".to_owned(),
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
        let document = ctx.gate.session(opened.id)?;
        let text = document.text();
        let block_index = BlockIndex::build(document.syntax(), text);
        let mut resolved_ref: Option<String> = None;
        let mut tracked_from: Option<String> = None;
        let range = if let Some(raw_ref) = &args.block_ref {
            let resolution = block_index
                .resolve_str(raw_ref)
                .map_err(|err| ToolFailure::new(ErrorCode::InvalidArgument, err.message))?;
            match resolution {
                BlockRefResolution::Exact(block) => {
                    resolved_ref = Some(block.block_ref.clone());
                    block.range.clone()
                }
                BlockRefResolution::Moved { block, from_path } => {
                    resolved_ref = Some(block.block_ref.clone());
                    tracked_from = Some(format!(
                        "#{}~{}",
                        format_path(&from_path),
                        block.fingerprint
                    ));
                    block.range.clone()
                }
                BlockRefResolution::Stale(stale) => {
                    return Err(ToolFailure::stale_ref(stale).into());
                }
            }
        } else {
            match (&args.section_slug, &args.line_range) {
                (Some(slug), _) => locate(document, slug)?.range,
                (None, None) => BufferOffset::ZERO..text.end(),
                (None, Some(lines)) => line_bytes(text, lines),
            }
        };
        let (range, truncated) = page(text, range, args.byte_offset)?;
        let in_page = block_index.in_range(&range);
        let (blocks, blocks_truncated) = blocks_json(document, &in_page);
        let mut response = json!({
            "path": opened.path.as_str(),
            "revision": opened.revision.get(),
            "text": text.slice(range.clone()),
            "range": { "start": range.start.get(), "end": range.end.get() },
            "total_lines": text.line_count(),
            "truncated": truncated,
            "next_offset": truncated.then(|| range.end.get()),
            "blocks": blocks,
        });
        if let Some(obj) = response.as_object_mut() {
            if let Some(block_ref) = resolved_ref {
                obj.insert("block_ref".to_owned(), Value::String(block_ref));
            }
            if let Some(from) = tracked_from {
                obj.insert("tracked_from".to_owned(), Value::String(from));
            }
            if blocks_truncated {
                obj.insert("blocks_truncated".to_owned(), Value::Bool(true));
            }
        }
        Ok(response)
    }
}

/// The page of `range` to return: it starts at `offset` when given and holds at
/// most [`MAX_READ_BYTES`], ending on a character boundary. The flag says
/// whether more of `range` follows.
fn page(
    text: &Rope,
    range: Range<BufferOffset>,
    offset: Option<usize>,
) -> Result<(Range<BufferOffset>, bool), ToolFailure> {
    let start = match offset {
        None => range.start,
        Some(offset) => {
            let start = BufferOffset::new(offset);
            if start < range.start || start > range.end || !text.is_char_boundary(start) {
                return Err(ToolFailure::new(
                    ErrorCode::InvalidArgument,
                    "byte_offset is outside the requested range or inside a character",
                ));
            }
            start
        }
    };
    if BufferOffset::range_len(&(start..range.end)) <= MAX_READ_BYTES {
        return Ok((start..range.end, false));
    }
    let mut end = start + MAX_READ_BYTES;
    while end > start && !text.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    Ok((start..end, true))
}

/// The bytes of lines `start..=end` (1-based), terminators included, clamped
/// to the document.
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
