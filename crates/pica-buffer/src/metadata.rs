//! File encoding metadata and the byte-exact decode / encode round trip
//! (docs §4.1).

use serde::{Deserialize, Serialize};

use crate::error::DecodeError;
use crate::rope::Rope;

const UTF8_BOM: &[u8] = b"\xEF\xBB\xBF";

/// The line ending a document predominantly uses. Structural commands insert
/// new lines with it; existing line endings are never rewritten.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub enum LineEnding {
    /// `\n`.
    #[default]
    Lf,
    /// `\r\n`.
    Crlf,
}

impl LineEnding {
    /// Returns the line ending's text.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Lf => "\n",
            Self::Crlf => "\r\n",
        }
    }

    /// Rewrites CRLF, LF and lone CR in `text` to this line ending.
    #[must_use]
    pub fn normalize(self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut chars = text.chars().peekable();
        while let Some(character) = chars.next() {
            match character {
                '\r' => {
                    chars.next_if_eq(&'\n');
                    out.push_str(self.as_str());
                }
                '\n' => out.push_str(self.as_str()),
                other => out.push(other),
            }
        }
        out
    }

    /// Returns the dominant line ending of `text`: [`LineEnding::Crlf`] when
    /// strictly more line breaks are `\r\n` than bare `\n`, otherwise
    /// [`LineEnding::Lf`] (including for text without line breaks). A lone
    /// `\r` is not a line break.
    #[must_use]
    pub fn detect(text: &Rope) -> Self {
        let mut crlf = 0usize;
        let mut lf = 0usize;
        let mut previous = None;
        for byte in text.chunks().flat_map(str::bytes) {
            if byte == b'\n' {
                if previous == Some(b'\r') {
                    crlf += 1;
                } else {
                    lf += 1;
                }
            }
            previous = Some(byte);
        }
        if crlf > lf { Self::Crlf } else { Self::Lf }
    }
}

/// How a document's text was stored on disk. The encoding is always UTF-8.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub struct BufferMetadata {
    /// Whether the file started with a UTF-8 byte order mark.
    pub has_bom: bool,
    /// The dominant line ending, used for newly inserted lines.
    pub line_ending: LineEnding,
}

impl BufferMetadata {
    /// Validates the complete file and borrows its UTF-8 content without a leading
    /// BOM. Searches can use the editor's exact byte coordinates without building a rope.
    ///
    /// # Errors
    ///
    /// Invalid UTF-8 is reported at the original file offset, including any BOM.
    pub fn utf8_content(bytes: &[u8]) -> Result<&str, DecodeError> {
        let body = bytes.strip_prefix(UTF8_BOM).unwrap_or(bytes);
        std::str::from_utf8(body).map_err(|error| DecodeError::InvalidUtf8 {
            position: bytes.len() - body.len() + error.valid_up_to(),
        })
    }

    /// Decodes raw file bytes into buffer text and metadata.
    ///
    /// A leading UTF-8 BOM is stripped and remembered; everything else
    /// becomes the text verbatim, line endings included.
    ///
    /// # Errors
    ///
    /// Returns [`DecodeError::InvalidUtf8`] with the position of the first
    /// invalid byte (counted from the start of `bytes`, BOM included). The
    /// input is never decoded lossily.
    pub fn decode(bytes: &[u8]) -> Result<(Rope, Self), DecodeError> {
        let text = Self::utf8_content(bytes)?;
        let has_bom = text.len() != bytes.len();
        let rope = Rope::from(text);
        let line_ending = LineEnding::detect(&rope);
        Ok((
            rope,
            Self {
                has_bom,
                line_ending,
            },
        ))
    }

    /// Iterates the exact bytes to be saved without flattening the rope.
    /// The optional UTF-8 BOM is always the first chunk.
    pub fn encoded_chunks<'a>(&self, text: &'a Rope) -> impl Iterator<Item = &'a [u8]> {
        self.has_bom
            .then_some(UTF8_BOM)
            .into_iter()
            .chain(text.chunks().map(str::as_bytes))
    }

    /// Encodes `text` for saving: the BOM if the file had one, then the rope
    /// bytes exactly as they are.
    #[must_use]
    pub fn encode(&self, text: &Rope) -> Vec<u8> {
        let bom = if self.has_bom { UTF8_BOM } else { &[] };
        let mut bytes = Vec::with_capacity(bom.len() + text.len());
        for chunk in self.encoded_chunks(text) {
            bytes.extend_from_slice(chunk);
        }
        bytes
    }
}
