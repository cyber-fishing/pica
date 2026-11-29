//! Newline-delimited MCP framing shared by the local server and Live proxy.

use std::io::{self, BufRead, Write};

use crate::protocol::{PARSE_ERROR, RpcError, failure};

/// The default maximum number of input bytes before the newline.
pub const DEFAULT_MAX_LINE_BYTES: usize = 32 << 20;

/// One input line, after applying the MCP stdio framing rules.
pub enum Frame<'a> {
    /// No further input.
    Eof,
    /// A blank line that should be ignored.
    Blank,
    /// A nonempty UTF-8 message, trimmed for JSON-RPC dispatch.
    Message(&'a str),
    /// An oversized or invalid UTF-8 line, as a serialized JSON-RPC error.
    ParseError(String),
}

/// Reads one bounded frame at a time, reusing its line buffer.
pub struct Reader {
    max_line_bytes: usize,
    buffer: Vec<u8>,
}

impl Reader {
    /// Sets the maximum number of bytes allowed before a line's LF.
    #[must_use]
    pub const fn new(max_line_bytes: usize) -> Self {
        Self {
            max_line_bytes,
            buffer: Vec::new(),
        }
    }

    /// Reads one frame. An oversized line is drained through the next LF or
    /// EOF without retaining more than the configured limit.
    ///
    /// # Errors
    ///
    /// Returns the first error reported by the input stream.
    pub fn read(&mut self, input: &mut (impl BufRead + ?Sized)) -> io::Result<Frame<'_>> {
        let frame = match self.read_line(input)? {
            Line::Eof => Frame::Eof,
            Line::TooLong => parse_error(format!(
                "parse error: the line is longer than {} bytes",
                self.max_line_bytes
            )),
            Line::Complete => match std::str::from_utf8(&self.buffer).map(str::trim) {
                Ok("") => Frame::Blank,
                Ok(message) => Frame::Message(message),
                Err(_) => parse_error("parse error: input is not valid UTF-8"),
            },
        };
        Ok(frame)
    }

    fn read_line(&mut self, input: &mut (impl BufRead + ?Sized)) -> io::Result<Line> {
        self.buffer.clear();
        let mut too_long = false;
        loop {
            let available = input.fill_buf()?;
            if available.is_empty() {
                return Ok(if too_long {
                    Line::TooLong
                } else if self.buffer.is_empty() {
                    Line::Eof
                } else {
                    Line::Complete
                });
            }
            let newline = available.iter().position(|&byte| byte == b'\n');
            let content = newline.unwrap_or(available.len());
            if !too_long {
                if self.buffer.len().saturating_add(content) > self.max_line_bytes {
                    too_long = true;
                    self.buffer.clear();
                } else if let Some(chunk) = available.get(..content) {
                    self.buffer.extend_from_slice(chunk);
                }
            }
            input.consume(newline.map_or(content, |at| at + 1));
            if newline.is_some() {
                return Ok(if too_long {
                    Line::TooLong
                } else {
                    Line::Complete
                });
            }
        }
    }
}

enum Line {
    Eof,
    Complete,
    TooLong,
}

fn parse_error<'a>(message: impl Into<String>) -> Frame<'a> {
    Frame::ParseError(failure(None, &RpcError::new(PARSE_ERROR, message)))
}

/// Writes one JSON-RPC response followed by LF and flushes the output.
///
/// # Errors
///
/// Returns the first error reported by the output stream.
pub fn write_response(output: &mut (impl Write + ?Sized), response: &str) -> io::Result<()> {
    output.write_all(response.as_bytes())?;
    output.write_all(b"\n")?;
    output.flush()
}
