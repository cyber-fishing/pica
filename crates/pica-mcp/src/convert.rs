//! The JSON boundary: raw client integers become validated buffer coordinates
//! here and nowhere else.

use std::ops::Range;

use pica_buffer::{BufferOffset, Rope, TextEdit, TextSource};
use serde::Deserialize;

use crate::error::{ErrorCode, ToolFailure};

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

/// One edit as sent by the client.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EditArg {
    range: RangeArg,
    replacement: String,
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

/// Converts client edits, expressed against `text`, into a sorted batch that
/// the rope has validated: in bounds, on character boundaries, not
/// overlapping, and never starting or ending between the `\r` and the `\n`
/// of a CRLF line ending.
///
/// # Errors
///
/// Returns [`ErrorCode::InvalidEdit`] for any invalid edit.
pub(crate) fn to_text_edits(text: &Rope, edits: &[EditArg]) -> Result<Vec<TextEdit>, ToolFailure> {
    let mut converted = edits
        .iter()
        .map(|edit| {
            let range = match edit.range {
                RangeArg::Bytes { start, end } => offset(start)?..offset(end)?,
                RangeArg::Points { start, end } => {
                    point_offset(text, start)?..point_offset(text, end)?
                }
            };
            Ok(TextEdit::replace(range, edit.replacement.clone()))
        })
        .collect::<Result<Vec<_>, ToolFailure>>()?;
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
    Ok(converted)
}

/// Whether `at`, a valid offset of `text`, lies between a `\r` and a `\n`.
fn splits_crlf(text: &Rope, at: BufferOffset) -> bool {
    at > BufferOffset::ZERO && text.slice(at.saturating_sub(1)..at + 1) == "\r\n"
}

/// Decodes `%XX` escapes.
///
/// # Errors
///
/// Returns a message for a malformed escape or a result that is not UTF-8.
pub(crate) fn percent_decode(input: &str) -> Result<String, String> {
    let bytes = input.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        if byte == b'%' {
            let value = bytes
                .get(index + 1..index + 3)
                .and_then(|hex| std::str::from_utf8(hex).ok())
                .filter(|hex| hex.bytes().all(|digit| digit.is_ascii_hexdigit()))
                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
                .ok_or_else(|| format!("malformed percent escape at byte {index}"))?;
            decoded.push(value);
            index += 3;
        } else {
            decoded.push(byte);
            index += 1;
        }
    }
    String::from_utf8(decoded).map_err(|_| "percent-decoded path is not valid UTF-8".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_decoding_handles_cjk_and_rejects_garbage() {
        assert_eq!(
            percent_decode("%E7%AC%94%E8%AE%B0.md").as_deref(),
            Ok("笔记.md")
        );
        assert!(percent_decode("a%2").is_err());
        assert!(percent_decode("a%zz").is_err());
        assert!(percent_decode("%FF").is_err());
    }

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
