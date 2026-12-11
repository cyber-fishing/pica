//! Shared writers for text and JSON output.

use std::io::Write;

use serde::Serialize;

use crate::error::CliError;

/// Writes `value` as one line of JSON. JSON already escapes C0 controls inside
/// strings; DEL and the C1 range (which includes the 8-bit CSI) are escaped here
/// too, so no string content can reach a terminal as a control sequence.
pub(crate) fn write_json(out: &mut dyn Write, value: &impl Serialize) -> Result<(), CliError> {
    let text = serde_json::to_string(value)?;
    let mut safe = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_control() {
            safe.push_str(&format!("\\u{:04x}", u32::from(c)));
        } else {
            safe.push(c);
        }
    }
    write_line(out, &safe)
}

/// Writes `value` as pretty-printed JSON followed by a trailing newline.
pub(crate) fn write_json_pretty(
    out: &mut dyn Write,
    value: &impl Serialize,
) -> Result<(), CliError> {
    serde_json::to_writer_pretty(&mut *out, value)?;
    out.write_all(b"\n")
        .map_err(|source| CliError::io("writing output", source))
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
