//! Length-prefixed JSON frames with an allocation limit before reading.

use std::io::{Read, Write};

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::transport::IpcError;

/// A serialization sink that refuses to grow past `limit` bytes, so an
/// oversized value fails while it is being encoded instead of after it has been
/// allocated in full.
struct BoundedBuffer {
    bytes: Vec<u8>,
    limit: usize,
}

impl Write for BoundedBuffer {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if buf.len() > self.limit - self.bytes.len() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::OutOfMemory,
                "IPC frame over the limit",
            ));
        }
        self.bytes.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Writes one big-endian-length-prefixed JSON value.
///
/// # Errors
///
/// Returns [`IpcError::FrameTooLarge`] before writing if the encoded value
/// exceeds `max_bytes` (encoding stops at the limit), [`IpcError::Protocol`]
/// for serialization failures, or the underlying I/O error.
pub fn write_json<T: Serialize>(
    output: &mut impl Write,
    value: &T,
    max_bytes: usize,
) -> Result<(), IpcError> {
    let mut buffer = BoundedBuffer {
        bytes: Vec::new(),
        limit: max_bytes.min(u32::MAX as usize),
    };
    serde_json::to_writer(&mut buffer, value).map_err(|error| {
        if error.is_io() {
            IpcError::FrameTooLarge { limit: max_bytes }
        } else {
            IpcError::Protocol(error.to_string())
        }
    })?;
    let length = u32::try_from(buffer.bytes.len())
        .map_err(|_| IpcError::FrameTooLarge { limit: max_bytes })?;
    output.write_all(&length.to_be_bytes())?;
    output.write_all(&buffer.bytes)?;
    output.flush()?;
    Ok(())
}

/// Reads one big-endian-length-prefixed JSON value.
///
/// `Ok(None)` is a clean EOF before the next length prefix. An EOF in the
/// middle of a frame, an overlong frame, malformed JSON, and an incorrect JSON
/// shape are errors. The announced length is checked before allocating.
///
/// # Errors
///
/// Returns [`IpcError::FrameTooLarge`], [`IpcError::Protocol`], or an I/O error.
pub fn read_json<T: DeserializeOwned>(
    input: &mut impl Read,
    max_bytes: usize,
) -> Result<Option<T>, IpcError> {
    let mut prefix = [0_u8; 4];
    let mut read = 0;
    while read < prefix.len() {
        let count = input.read(&mut prefix[read..])?;
        if count == 0 {
            if read == 0 {
                return Ok(None);
            }
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "truncated IPC frame length",
            )
            .into());
        }
        read += count;
    }
    let length = u32::from_be_bytes(prefix) as usize;
    if length > max_bytes {
        return Err(IpcError::FrameTooLarge { limit: max_bytes });
    }
    let mut bytes = vec![0; length];
    input.read_exact(&mut bytes)?;
    let value =
        serde_json::from_slice(&bytes).map_err(|error| IpcError::Protocol(error.to_string()))?;
    Ok(Some(value))
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn frames_round_trip_and_stop_at_clean_eof() {
        let mut bytes = Vec::new();
        write_json(&mut bytes, &"中文🙂", 128).expect("write");
        write_json(&mut bytes, &42_u64, 128).expect("write");
        let mut input = Cursor::new(bytes);
        assert_eq!(
            read_json::<String>(&mut input, 128).expect("first"),
            Some("中文🙂".to_owned())
        );
        assert_eq!(read_json::<u64>(&mut input, 128).expect("second"), Some(42));
        assert_eq!(read_json::<u64>(&mut input, 128).expect("eof"), None);
    }

    #[test]
    fn oversized_frames_are_rejected_before_allocation() {
        let mut bytes = Vec::new();
        write_json(&mut bytes, &"too long", 4).expect_err("limit");
        assert!(
            bytes.is_empty(),
            "an oversized value writes no partial frame"
        );

        let mut input = Cursor::new(1024_u32.to_be_bytes());
        assert!(matches!(
            read_json::<String>(&mut input, 16),
            Err(IpcError::FrameTooLarge { limit: 16 })
        ));
    }

    #[test]
    fn encoding_stops_at_the_limit_without_building_the_whole_value() {
        let huge = vec!["x".repeat(1 << 20); 64];
        let mut bytes = Vec::new();
        assert!(matches!(
            write_json(&mut bytes, &huge, 1024),
            Err(IpcError::FrameTooLarge { limit: 1024 })
        ));
        assert!(bytes.is_empty());
        write_json(&mut bytes, &"x".repeat(10), 12).expect("exactly at the limit");
    }

    #[test]
    fn truncated_and_malformed_frames_do_not_pass_as_eof() {
        assert!(read_json::<String>(&mut Cursor::new(vec![0, 0]), 16).is_err());
        assert!(read_json::<String>(&mut Cursor::new(vec![0, 0, 0, 1, b'x']), 16).is_err());
    }
}
