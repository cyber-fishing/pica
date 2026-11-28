//! `doc_read`: the in-memory text of a document, whole, by line range or by
//! heading section.

use std::ops::Range;

use pica_buffer::{BufferOffset, Rope, TextSource};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{MAX_READ_BYTES, Tool, ToolContext, ToolKind, object_schema, parse_args};
use crate::error::{ErrorCode, ToolError, ToolFailure};
use crate::sections::locate;

pub(super) struct DocRead;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    path: String,
    line_range: Option<LineRange>,
    section_slug: Option<String>,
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

    fn description(&self) -> &'static str {
        "Read a document's current text with its revision. Pass the revision back as \
         expected_revision when editing. line_range is 1-based and inclusive; the end is \
         clamped to the document and a start past the end returns empty text. The returned \
         byte range is the slice of the document that text covers. Alternatively pass \
         section_slug (from doc_outline) to read one heading section; it cannot be combined \
         with line_range, and an unknown slug fails with SECTION_NOT_FOUND. A response carries at \
         most 1 MiB of text: when `truncated` is true, call again with byte_offset set to \
         `next_offset` (same line_range or section_slug) to continue."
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
                "byte_offset": {
                    "type": "integer",
                    "minimum": 0,
                    "description": "Resume a truncated read here (the previous next_offset).",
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
        let document = ctx.gate.session(opened.id)?;
        let text = document.text();
        let range = match (&args.section_slug, &args.line_range) {
            (Some(slug), _) => locate(document, slug)?.range,
            (None, None) => BufferOffset::ZERO..text.end(),
            (None, Some(lines)) => line_bytes(text, lines),
        };
        let (range, truncated) = page(text, range, args.byte_offset)?;
        Ok(json!({
            "path": opened.path.as_str(),
            "revision": opened.revision.get(),
            "text": text.slice(range.clone()),
            "range": { "start": range.start.get(), "end": range.end.get() },
            "total_lines": text.line_count(),
            "truncated": truncated,
            "next_offset": truncated.then(|| range.end.get()),
        }))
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
