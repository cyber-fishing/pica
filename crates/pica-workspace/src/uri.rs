//! Percent encoding for workspace links. Consumers own URI routing and file policy.

/// A component could not be decoded as UTF-8.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum DecodeError {
    /// A percent sign wasn't followed by two hex digits.
    #[error("malformed percent escape at byte {index}")]
    MalformedEscape {
        /// The byte offset of the percent sign in the input.
        index: usize,
    },
    /// The decoded bytes were not valid UTF-8.
    #[error("percent-decoded path is not valid UTF-8")]
    InvalidUtf8,
}

/// Decodes exactly one layer of `%XX` escapes. Literal `+` stays `+`.
///
/// # Errors
///
/// Rejects malformed escapes and decoded bytes that are not UTF-8.
pub fn decode_component(input: &str) -> Result<String, DecodeError> {
    decode_utf8(decoded_bytes(input, false).collect::<Result<_, _>>()?)
}

/// Decodes site preview paths, retaining the historic `%+F` spelling of `%0F`.
///
/// # Errors
///
/// Rejects other malformed escapes and decoded bytes that are not UTF-8.
pub fn decode_preview_component(input: &str) -> Result<String, DecodeError> {
    decode_utf8(decoded_bytes(input, true).collect::<Result<_, _>>()?)
}

/// Decodes a Markdown destination, keeping stray percent signs literal and
/// accepting the historic `%+F` spelling of `%0F`.
///
/// # Errors
///
/// Rejects decoded bytes that are not UTF-8.
pub fn decode_link_component(input: &str) -> Result<String, DecodeError> {
    decode_utf8(link_bytes(input))
}

/// Decodes a Markdown destination for export, replacing invalid UTF-8 with U+FFFD.
#[must_use]
pub fn decode_link_component_lossy(input: &str) -> String {
    String::from_utf8_lossy(&link_bytes(input)).into_owned()
}

fn link_bytes(input: &str) -> Vec<u8> {
    decoded_bytes(input, true)
        .map(|byte| byte.unwrap_or(b'%'))
        .collect()
}

fn decode_utf8(bytes: Vec<u8>) -> Result<String, DecodeError> {
    String::from_utf8(bytes).map_err(|_| DecodeError::InvalidUtf8)
}

fn decoded_bytes(input: &str, legacy_plus: bool) -> impl Iterator<Item = Result<u8, DecodeError>> {
    let bytes = input.as_bytes();
    let mut index = 0;
    std::iter::from_fn(move || {
        let start = index;
        let &byte = bytes.get(index)?;
        index += 1;
        if byte != b'%' {
            return Some(Ok(byte));
        }
        let Some(decoded) = input
            .get(index..index + 2)
            .filter(|digits| legacy_plus || digits.bytes().all(|digit| digit.is_ascii_hexdigit()))
            .and_then(|digits| u8::from_str_radix(digits, 16).ok())
        else {
            return Some(Err(DecodeError::MalformedEscape { index: start }));
        };
        index += 2;
        Some(Ok(decoded))
    })
}

/// Encodes a URI path, preserving `/` and ASCII unreserved characters.
#[must_use]
pub fn encode_path(path: &str) -> String {
    encode_path_with(path, false)
}

/// Encodes a path in Markdown source, keeping non-ASCII names readable.
#[must_use]
pub fn encode_markdown_path(path: &str) -> String {
    encode_path_with(path, true)
}

fn encode_path_with(path: &str, preserve_unicode: bool) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut encoded = String::with_capacity(path.len());
    for character in path.chars() {
        if character.is_ascii_alphanumeric()
            || matches!(character, '/' | '-' | '.' | '_' | '~')
            || (preserve_unicode && !character.is_ascii())
        {
            encoded.push(character);
        } else {
            let mut bytes = [0; 4];
            for &byte in character.encode_utf8(&mut bytes).as_bytes() {
                encoded.push('%');
                encoded.push(char::from(HEX[usize::from(byte >> 4)]));
                encoded.push(char::from(HEX[usize::from(byte & 0x0f)]));
            }
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decoding_preserves_each_consumer_contract() {
        assert_eq!(
            decode_component("笔记%20%F0%9F%98%80+%2520").as_deref(),
            Ok("笔记 😀+%20")
        );
        assert_eq!(decode_component("%00").as_deref(), Ok("\0"));
        assert_eq!(decode_component("%FF"), Err(DecodeError::InvalidUtf8));
        for input in ["中%2", "中%xz", "中%+A", "中%字"] {
            assert_eq!(
                decode_component(input),
                Err(DecodeError::MalformedEscape { index: 3 })
            );
        }
        assert_eq!(decode_preview_component("a%+Ab").as_deref(), Ok("a\nb"));
        assert!(decode_preview_component("100%").is_err());
        assert_eq!(
            decode_link_component("100%/%x%20/%+A").as_deref(),
            Ok("100%/%x /\n")
        );
        assert_eq!(decode_link_component("%FF"), Err(DecodeError::InvalidUtf8));
        assert_eq!(decode_link_component_lossy("%FF/%zz"), "�/%zz");
    }

    #[test]
    fn uri_paths_and_markdown_source_round_trip() {
        let path = "目录/笔记 🙂+%.md";
        let url = encode_path(path);
        let markdown = encode_markdown_path(path);
        assert_eq!(
            url,
            "%E7%9B%AE%E5%BD%95/%E7%AC%94%E8%AE%B0%20%F0%9F%99%82%2B%25.md"
        );
        assert_eq!(markdown, "目录/笔记%20🙂%2B%25.md");
        assert_eq!(decode_component(&url).as_deref(), Ok(path));
        assert_eq!(decode_component(&markdown).as_deref(), Ok(path));
    }
}
