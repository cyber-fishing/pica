//! Shared writers for text and JSON output.

use std::io::Write;

use serde::Serialize;

use crate::error::CliError;

/// Writes `value` as one line of JSON.
pub(crate) fn write_json(out: &mut dyn Write, value: &impl Serialize) -> Result<(), CliError> {
    let text = serde_json::to_string(value)?;
    write_line(out, &text)
}

/// Writes `line` and a newline.
pub(crate) fn write_line(out: &mut dyn Write, line: &str) -> Result<(), CliError> {
    out.write_all(line.as_bytes())
        .and_then(|()| out.write_all(b"\n"))
        .map_err(|source| CliError::io("writing to stdout", source))
}

/// `text` with every control character (newline, escape, NUL, ...) written as
/// an escape sequence, so it cannot break a line of output apart or drive a
/// terminal.
pub(crate) fn escape_control(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_control() {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    out
}
