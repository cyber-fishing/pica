//! Character references (`&amp;`, `&#35;`, `&#x23;`) and the backslash
//! escapes and references resolved inside link destinations, titles and info
//! strings (CommonMark §2.4, §2.5).

use super::chars::is_ascii_punctuation;
use super::entities_table::ENTITIES;

/// The longest hexadecimal numeric reference digits (`&#x10FFFF;`).
const MAX_HEX_DIGITS: usize = 6;
/// The longest decimal numeric reference digits.
const MAX_DECIMAL_DIGITS: usize = 7;
/// The lengths an entity name may have.
const NAME_LENGTH: std::ops::RangeInclusive<usize> = 2..=32;

/// Decodes the text between `&` and `;` of a character reference, if it is a
/// well-formed numeric reference or a known named one.
fn decode_inner(inner: &str) -> Option<String> {
    if let Some(number) = inner.strip_prefix('#') {
        let (digits, radix, max) = match number.strip_prefix(['x', 'X']) {
            Some(hex) => (hex, 16, MAX_HEX_DIGITS),
            None => (number, 10, MAX_DECIMAL_DIGITS),
        };
        if digits.is_empty() || digits.len() > max || !digits.chars().all(|c| c.is_digit(radix)) {
            return None;
        }
        let value = u32::from_str_radix(digits, radix).ok()?;
        let decoded = match char::from_u32(value) {
            Some(c) if c != '\0' => c,
            _ => char::REPLACEMENT_CHARACTER,
        };
        return Some(decoded.to_string());
    }
    let bytes = inner.as_bytes();
    let well_formed = NAME_LENGTH.contains(&bytes.len())
        && bytes.first().is_some_and(u8::is_ascii_alphabetic)
        && bytes.iter().all(u8::is_ascii_alphanumeric);
    if !well_formed {
        return None;
    }
    let index = ENTITIES
        .binary_search_by(|(name, _)| name.as_bytes().cmp(bytes))
        .ok()?;
    ENTITIES.get(index).map(|&(_, text)| text.to_owned())
}

/// Returns the end of the character reference starting with the `&` at `at`
/// and the text it stands for, if there is a well-formed and known one.
pub(crate) fn reference_at(text: &str, at: usize) -> Option<(usize, String)> {
    let body = text.get(at..)?.strip_prefix('&')?;
    // The longest reference (`&#x10FFFF;`, a 32-letter name) is short, so the
    // search for `;` never needs to look far.
    let semicolon = body.as_bytes().iter().take(40).position(|&b| b == b';')?;
    let decoded = decode_inner(body.get(..semicolon)?)?;
    Some((at + 1 + semicolon + 1, decoded))
}

/// Decodes a complete character reference such as `&amp;`, `&#35;` or
/// `&hearts;` (all HTML5 named references are known); `None` when `reference`
/// is not exactly one known reference.
#[must_use]
pub fn decode_reference(reference: &str) -> Option<String> {
    let (end, decoded) = reference_at(reference, 0)?;
    (end == reference.len()).then_some(decoded)
}

/// Resolves backslash escapes and character references, as done for link
/// destinations, titles and code fence info strings.
#[must_use]
pub fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while let Some(c) = text.get(at..).and_then(|rest| rest.chars().next()) {
        match c {
            '\\' => match text.as_bytes().get(at + 1) {
                Some(&next) if is_ascii_punctuation(next) => {
                    out.push(char::from(next));
                    at += 2;
                }
                _ => {
                    out.push('\\');
                    at += 1;
                }
            },
            '&' => match reference_at(text, at) {
                Some((end, decoded)) => {
                    out.push_str(&decoded);
                    at = end;
                }
                None => {
                    out.push('&');
                    at += 1;
                }
            },
            _ => {
                out.push(c);
                at += c.len_utf8();
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_and_numeric_references_decode() {
        assert_eq!(decode_reference("&amp;").as_deref(), Some("&"));
        assert_eq!(
            decode_reference("&ngE;").as_deref(),
            Some("\u{2267}\u{338}")
        );
        assert_eq!(decode_reference("&#35;").as_deref(), Some("#"));
        assert_eq!(decode_reference("&#X22;").as_deref(), Some("\""));
        assert_eq!(decode_reference("&#0;").as_deref(), Some("\u{fffd}"));
        assert_eq!(decode_reference("&#xD800;").as_deref(), Some("\u{fffd}"));
        assert_eq!(decode_reference("&#87654321;"), None);
        assert_eq!(decode_reference("&MadeUpEntity;"), None);
        assert_eq!(decode_reference("&amp"), None);
    }

    #[test]
    fn unescape_resolves_escapes_and_references() {
        assert_eq!(unescape(r"f\*o &ouml;&#32;\q"), "f*o \u{f6} \\q");
        assert_eq!(unescape("中&amp;文"), "中&文");
    }
}
