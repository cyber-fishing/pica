//! The JSON boundary: raw client integers become validated buffer coordinates
//! here and nowhere else.

use std::ops::Range;

use pica_buffer::{BufferOffset, LineEnding, Rope, TextEdit, TextSource};
use pica_editor::DocumentSession;
use pica_markdown::{BlockIndex, BlockRef, BlockRefResolution, format_path};
use serde::Deserialize;

use crate::error::{ErrorCode, ToolError, ToolFailure};
use crate::sections::TrackedBlockRef;
use crate::splice::splice;

/// A byte range as sent by the client.
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub(crate) enum RangeArg {
    /// UTF-8 byte offsets.
    Bytes { start: u64, end: u64 },
    /// 1-based line, 0-based UTF-8 byte column.
    Points { start: PointArg, end: PointArg },
}

/// A byte range `{start, end}` as sent by the client, for the tools that
/// address a span the server reported.
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SpanArg {
    start: u64,
    end: u64,
}

impl SpanArg {
    /// The span as buffer offsets.
    ///
    /// # Errors
    ///
    /// Returns [`ErrorCode::InvalidArgument`] when an offset does not fit
    /// the platform's address space or the span ends before it starts.
    pub(crate) fn range(self) -> Result<Range<BufferOffset>, ToolFailure> {
        let invalid = || {
            ToolFailure::new(
                ErrorCode::InvalidArgument,
                format!("invalid span {}..{}", self.start, self.end),
            )
        };
        let start = usize::try_from(self.start).map_err(|_| invalid())?;
        let end = usize::try_from(self.end)
            .ok()
            .filter(|&end| end >= start)
            .ok_or_else(invalid)?;
        Ok(BufferOffset::new(start)..BufferOffset::new(end))
    }
}

/// A line/column position as sent by the client.
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PointArg {
    line: u64,
    column: u64,
}

/// Where a `block_ref`-addressed edit applies relative to its target block.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum BlockEditPosition {
    /// Replace the target block's entire byte range (or delete when replacement is empty).
    #[default]
    Replace,
    /// Insert normalized Markdown immediately before the target block.
    Before,
    /// Insert normalized Markdown immediately after the target block.
    After,
    /// Delete the target block's byte range.
    Delete,
}

/// One edit as sent by the client: either a byte/line `range` or a
/// self-verifying CST `block_ref`.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EditArg {
    #[serde(default)]
    range: Option<RangeArg>,
    #[serde(default)]
    block_ref: Option<String>,
    #[serde(default)]
    position: Option<BlockEditPosition>,
    #[serde(default)]
    replacement: Option<String>,
}

/// Validated, sorted buffer edits plus any `block_ref`s auto-tracked after a move.
pub(crate) struct ResolvedEdits {
    pub(crate) edits: Vec<TextEdit>,
    pub(crate) tracked_refs: Vec<TrackedBlockRef>,
}

/// Returns `true` when `edits` is non-empty and every edit uses `block_ref`.
pub(crate) fn all_block_ref_addressed(edits: &[EditArg]) -> bool {
    !edits.is_empty() && edits.iter().all(|edit| edit.block_ref.is_some())
}

/// Validates structural edit arguments before opening any document.
pub(crate) fn validate_edit_args(edits: &[EditArg]) -> Result<(), ToolError> {
    for edit in edits {
        match (&edit.range, &edit.block_ref) {
            (Some(_), Some(_)) => {
                return Err(ToolError::InvalidParams(
                    "an edit cannot specify both range and block_ref".to_owned(),
                ));
            }
            (None, None) => {
                return Err(ToolError::InvalidParams(
                    "an edit must specify either range or block_ref".to_owned(),
                ));
            }
            (Some(_), None) => {
                if edit.position.is_some() {
                    return Err(ToolError::InvalidParams(
                        "position is only valid with block_ref edits".to_owned(),
                    ));
                }
                if edit.replacement.is_none() {
                    return Err(ToolError::InvalidParams(
                        "range edits require a replacement string".to_owned(),
                    ));
                }
            }
            (None, Some(raw_ref)) => {
                BlockRef::parse(raw_ref).map_err(|err| ToolError::InvalidParams(err.message))?;
                let pos = edit.position.unwrap_or_default();
                match pos {
                    BlockEditPosition::Delete => {
                        if let Some(rep) = &edit.replacement
                            && !rep.is_empty()
                        {
                            return Err(ToolError::InvalidParams(
                                "position delete requires an empty or omitted replacement"
                                    .to_owned(),
                            ));
                        }
                    }
                    BlockEditPosition::Replace => {
                        if edit.replacement.is_none() {
                            return Err(ToolError::InvalidParams(
                                "block_ref replace edits require a replacement string".to_owned(),
                            ));
                        }
                    }
                    BlockEditPosition::Before | BlockEditPosition::After => {
                        let Some(rep) = &edit.replacement else {
                            return Err(ToolError::InvalidParams(
                                "block_ref before/after edits require a replacement string"
                                    .to_owned(),
                            ));
                        };
                        if rep.trim().is_empty() {
                            return Err(ToolFailure::new(
                                ErrorCode::InvalidArgument,
                                "replacement is blank; before/after insertion requires non-blank text",
                            )
                            .into());
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

fn invalid_edit(message: impl Into<String>) -> ToolFailure {
    ToolFailure::new(ErrorCode::InvalidEdit, message)
}

fn offset(value: u64) -> Result<BufferOffset, ToolFailure> {
    usize::try_from(value)
        .map(BufferOffset::new)
        .map_err(|_| invalid_edit(format!("offset {value} is too large")))
}

fn point_offset(text: &Rope, point: PointArg) -> Result<BufferOffset, ToolFailure> {
    let row = point
        .line
        .checked_sub(1)
        .and_then(|row| u32::try_from(row).ok())
        .ok_or_else(|| invalid_edit(format!("line {} is out of range", point.line)))?;
    let line = text
        .line_range(row)
        .ok_or_else(|| invalid_edit(format!("line {} does not exist", point.line)))?;
    let column = usize::try_from(point.column)
        .ok()
        .filter(|&column| column <= BufferOffset::range_len(&line))
        .ok_or_else(|| {
            invalid_edit(format!(
                "column {} is past the end of line {}",
                point.column, point.line
            ))
        })?;
    Ok(line.start + column)
}

/// Converts client edits (byte/line ranges and/or self-verifying `block_ref`s)
/// expressed against `document` into a validated, sorted transaction batch.
///
/// # Errors
///
/// Returns [`ErrorCode::InvalidEdit`] for invalid ranges, [`ErrorCode::StaleRef`]
/// when a `block_ref` no longer matches its target block, or
/// [`ErrorCode::InvalidArgument`] for malformed `block_ref` strings.
pub(crate) fn resolve_edits(
    document: &DocumentSession,
    edits: &[EditArg],
) -> Result<ResolvedEdits, ToolFailure> {
    let text = document.text();
    let needs_blocks = edits.iter().any(|edit| edit.block_ref.is_some());
    let block_index = needs_blocks.then(|| BlockIndex::build(document.syntax(), text));
    let mut tracked_refs = Vec::new();
    let mut converted = Vec::with_capacity(edits.len());

    for edit in edits {
        if let Some(range_arg) = edit.range {
            let range = match range_arg {
                RangeArg::Bytes { start, end } => offset(start)?..offset(end)?,
                RangeArg::Points { start, end } => {
                    point_offset(text, start)?..point_offset(text, end)?
                }
            };
            let replacement = edit.replacement.clone().unwrap_or_default();
            converted.push(TextEdit::replace(range, replacement));
        } else if let Some(raw_ref) = &edit.block_ref {
            let Some(index) = block_index.as_ref() else {
                return Err(ToolFailure::new(
                    ErrorCode::Internal,
                    "missing block index for block_ref edit",
                ));
            };
            let resolution = index
                .resolve_str(raw_ref)
                .map_err(|err| ToolFailure::new(ErrorCode::InvalidArgument, err.message))?;
            let block = match resolution {
                BlockRefResolution::Exact(block) => block,
                BlockRefResolution::Moved { block, from_path } => {
                    tracked_refs.push(TrackedBlockRef {
                        requested: format!("#{}~{}", format_path(&from_path), block.fingerprint),
                        resolved: block.block_ref.clone(),
                    });
                    block
                }
                BlockRefResolution::Stale(stale) => return Err(ToolFailure::stale_ref(stale)),
            };
            let pos = edit.position.unwrap_or_default();
            let text_edit = match pos {
                BlockEditPosition::Delete => TextEdit::replace(block.range.clone(), String::new()),
                BlockEditPosition::Replace => {
                    let mut replacement = edit.replacement.clone().unwrap_or_default();
                    if !replacement.is_empty()
                        && !replacement.ends_with('\n')
                        && !replacement.ends_with('\r')
                    {
                        let orig = text.slice(block.range.clone());
                        if orig.ends_with("\r\n") {
                            replacement.push_str("\r\n");
                        } else if orig.ends_with('\n') {
                            replacement.push('\n');
                        }
                    }
                    TextEdit::replace(block.range.clone(), replacement)
                }
                BlockEditPosition::Before => {
                    let replacement = edit.replacement.as_deref().unwrap_or_default();
                    let eol = block_line_ending(text, block.range.end)
                        .unwrap_or(document.metadata().line_ending);
                    splice(text, block.range.start..block.range.start, replacement, eol)
                }
                BlockEditPosition::After => {
                    let replacement = edit.replacement.as_deref().unwrap_or_default();
                    let eol = block_line_ending(text, block.range.end)
                        .unwrap_or(document.metadata().line_ending);
                    splice(text, block.range.end..block.range.end, replacement, eol)
                }
            };
            converted.push(text_edit);
        }
    }

    // Stable, so several insertions at one offset keep the client's order.
    converted.sort_by_key(|edit| (edit.range.start, edit.range.end));
    text.validate_edits(&converted)?;
    for edit in &converted {
        for at in [edit.range.start, edit.range.end] {
            if splits_crlf(text, at) {
                return Err(invalid_edit(format!(
                    "offset {} is inside a CRLF line ending",
                    at.get()
                )));
            }
        }
    }
    Ok(ResolvedEdits {
        edits: converted,
        tracked_refs,
    })
}

fn block_line_ending(text: &Rope, end: BufferOffset) -> Option<LineEnding> {
    let tail = text.slice(end.saturating_sub(2)..end);
    if tail.ends_with("\r\n") {
        Some(LineEnding::Crlf)
    } else if tail.ends_with('\n') {
        Some(LineEnding::Lf)
    } else {
        None
    }
}

/// Whether `at`, a valid offset of `text`, lies between a `\r` and a `\n`.
fn splits_crlf(text: &Rope, at: BufferOffset) -> bool {
    at > BufferOffset::ZERO && text.slice(at.saturating_sub(1)..at + 1) == "\r\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_column_uses_byte_columns_and_rejects_terminators() {
        let text = Rope::from("你好\r\nb");
        let at = |line, column| point_offset(&text, PointArg { line, column });
        assert_eq!(at(1, 6).map(BufferOffset::get), Ok(6));
        assert!(at(1, 7).is_err());
        assert_eq!(at(2, 1).map(BufferOffset::get), Ok(9));
        assert!(at(0, 0).is_err());
        assert!(at(3, 0).is_err());
    }
}
