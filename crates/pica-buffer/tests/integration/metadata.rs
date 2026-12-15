//! File decoding and encoding: BOM, line endings and invalid UTF-8.

// Tests may unwrap: a panic is the failure report.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_buffer::{BufferMetadata, DecodeError, LineEnding, Rope};
use proptest::prelude::*;

fn round_trip(bytes: &[u8]) -> BufferMetadata {
    let (rope, metadata) = BufferMetadata::decode(bytes).unwrap();
    assert_eq!(metadata.encode(&rope), bytes);
    metadata
}

#[test]
fn bom_is_stripped_remembered_and_re_emitted() {
    let bytes = b"\xEF\xBB\xBF# Title\r\nbody\r\n";
    let (rope, metadata) = BufferMetadata::decode(bytes).unwrap();
    assert_eq!(rope.to_string(), "# Title\r\nbody\r\n");
    assert_eq!(
        metadata,
        BufferMetadata {
            has_bom: true,
            line_ending: LineEnding::Crlf
        }
    );
    assert_eq!(metadata.encode(&rope), bytes);
    assert!(!round_trip("no bom\n".as_bytes()).has_bom);
    // Only a leading BOM is special.
    let inner = "a\u{feff}b".as_bytes();
    assert!(!round_trip(inner).has_bom);
    assert!(round_trip(b"\xEF\xBB\xBF").has_bom);
}

#[test]
fn dominant_line_ending_is_detected() {
    assert_eq!(round_trip(b"").line_ending, LineEnding::Lf);
    assert_eq!(round_trip(b"one line").line_ending, LineEnding::Lf);
    assert_eq!(round_trip(b"a\nb\nc\r\n").line_ending, LineEnding::Lf);
    assert_eq!(round_trip(b"a\r\nb\r\nc\n").line_ending, LineEnding::Crlf);
    assert_eq!(round_trip(b"a\r\nb\n").line_ending, LineEnding::Lf);
    // Lone carriage returns are not line breaks.
    assert_eq!(round_trip(b"a\rb\rc\r\n").line_ending, LineEnding::Crlf);
    assert_eq!(LineEnding::Crlf.as_str(), "\r\n");
    assert_eq!(
        LineEnding::detect(&Rope::from("x\r\n".repeat(3000))),
        LineEnding::Crlf
    );
}

#[test]
fn normalization_rewrites_mixed_line_endings_without_touching_text() {
    let text = "\r\n甲\r🙂\n乙\r\r\n";
    assert_eq!(LineEnding::Lf.normalize(text), "\n甲\n🙂\n乙\n\n");
    assert_eq!(
        LineEnding::Crlf.normalize(text),
        "\r\n甲\r\n🙂\r\n乙\r\n\r\n"
    );
    assert_eq!(LineEnding::Crlf.normalize(""), "");
}

#[test]
fn invalid_utf8_is_rejected_with_its_position() {
    assert_eq!(
        BufferMetadata::decode(b"ab\xFFcd"),
        Err(DecodeError::InvalidUtf8 { position: 2 })
    );
    assert_eq!(
        BufferMetadata::decode(b"\xEF\xBB\xBFab\xC3"),
        Err(DecodeError::InvalidUtf8 { position: 5 })
    );
    // A truncated three-byte sequence after valid multi-byte text.
    let mut bytes = "你好".as_bytes().to_vec();
    bytes.extend_from_slice(&[0xE4, 0xBD]);
    assert_eq!(
        BufferMetadata::decode(&bytes),
        Err(DecodeError::InvalidUtf8 { position: 6 })
    );
}

proptest! {
    #[test]
    fn decoding_then_encoding_is_byte_exact(
        body in "(\\PC|\r\n|\n|\r){0,200}",
        bom in any::<bool>(),
    ) {
        let mut bytes = if bom { vec![0xEF, 0xBB, 0xBF] } else { Vec::new() };
        bytes.extend_from_slice(body.as_bytes());
        let (rope, metadata) = BufferMetadata::decode(&bytes).unwrap();
        prop_assert_eq!(metadata.has_bom, bom);
        prop_assert_eq!(rope.to_string(), body);
        prop_assert_eq!(metadata.encode(&rope), bytes);
    }

    #[test]
    fn arbitrary_bytes_never_decode_lossily(bytes in prop::collection::vec(any::<u8>(), 0..64)) {
        match BufferMetadata::decode(&bytes) {
            Ok((rope, metadata)) => prop_assert_eq!(metadata.encode(&rope), bytes),
            Err(DecodeError::InvalidUtf8 { position }) => {
                let start = if bytes.starts_with(b"\xEF\xBB\xBF") { 3 } else { 0 };
                let error = std::str::from_utf8(&bytes[start..]).unwrap_err();
                prop_assert_eq!(position, start + error.valid_up_to());
            }
        }
    }
}
