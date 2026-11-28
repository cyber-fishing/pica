//! Streaming a Pandoc JSON AST into a child's standard input.
//!
//! The AST is serialised straight into the pipe through a small buffer, so a
//! large document costs no second full copy as a `String` or `Vec`. The bytes
//! are exactly those of [`serde_json::Value::to_string`] (compact, sorted
//! keys), so what Pandoc reads does not depend on how it was delivered.

use std::io::{self, BufWriter, Write};

use serde_json::Value;

/// The most JSON bytes one export feeds to Pandoc (256 MiB). A document that
/// serialises to more is refused instead of exhausting the child's memory.
pub(crate) const MAX_JSON_BYTES: u64 = 256 * 1024 * 1024;

/// Fails with `InvalidData` once more than `left` bytes would pass through.
struct Bounded<W> {
    inner: W,
    left: u64,
    limit: u64,
}

impl<W: Write> Write for Bounded<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let len = buf.len() as u64;
        if len > self.left {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("the document AST is larger than {} bytes", self.limit),
            ));
        }
        self.left -= len;
        self.inner.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// Writes `value` as compact JSON to `out`, at most `limit` bytes.
///
/// # Errors
///
/// The error of `out` (a `BrokenPipe` when the reader exited early), or
/// `InvalidData` when the JSON would exceed `limit`.
pub(crate) fn write_json(value: &Value, out: &mut (dyn Write + '_), limit: u64) -> io::Result<()> {
    let mut bounded = Bounded {
        inner: BufWriter::new(out),
        left: limit,
        limit,
    };
    serde_json::to_writer(&mut bounded, value)?;
    bounded.flush()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::write_json;

    #[test]
    fn the_stream_equals_the_compact_string() {
        let value = json!({"b": ["汉字 \u{1F600}", 1.5, null], "a": {"z": 1, "y": "\n\"q\""}});
        let mut out = Vec::new();
        write_json(&value, &mut out, 1 << 20).unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), value.to_string());
    }

    #[test]
    fn a_document_over_the_limit_is_refused() {
        let value = json!({"t": "x".repeat(100)});
        let mut out = Vec::new();
        let error = write_json(&value, &mut out, 50).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert!(out.len() <= 50);
    }

    #[test]
    fn a_document_exactly_at_the_limit_is_accepted() {
        let value = json!({"t": "x"});
        let length = value.to_string().len() as u64;
        let mut out = Vec::new();
        write_json(&value, &mut out, length).unwrap();
        assert_eq!(out.len() as u64, length);
    }

    #[test]
    fn a_closed_pipe_keeps_its_error_kind() {
        struct Closed;
        impl std::io::Write for Closed {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                Err(std::io::ErrorKind::BrokenPipe.into())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let value = json!({"t": "x".repeat(20_000)});
        let error = write_json(&value, &mut Closed, 1 << 20).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe);
    }
}
