//! The micro-syntax of links: destinations, titles, labels and the URL
//! normalisation (CommonMark §6.3). All functions are pure scanners over the
//! virtual text and return end offsets; they never allocate except
//! [`normalize_uri`].

use super::chars::{is_ascii_punctuation, is_markup_whitespace};

/// The most characters a link label may contain.
const MAX_LABEL_CHARS: usize = 1000;

/// The deepest nesting of parentheses in a link destination, as in the
/// reference implementation (cmark). Deeper nesting is not a destination,
/// which also bounds the scan of an unmatched `(`.
const MAX_PAREN_DEPTH: usize = 32;

/// Skips spaces and tabs, at most one line ending, and spaces and tabs again.
pub(super) fn skip_spnl(text: &str, at: usize) -> usize {
    let bytes = text.as_bytes();
    let skip_blanks = |mut at: usize| {
        while matches!(bytes.get(at), Some(b' ' | b'\t')) {
            at += 1;
        }
        at
    };
    let mut at = skip_blanks(at);
    match bytes.get(at) {
        Some(b'\r') if bytes.get(at + 1) == Some(&b'\n') => at += 2,
        Some(b'\n' | b'\r') => at += 1,
        _ => return at,
    }
    skip_blanks(at)
}

/// Returns `true` when the byte at `at` is a backslash that escapes the
/// following ASCII punctuation character.
fn escapes_next(bytes: &[u8], at: usize) -> bool {
    bytes.get(at) == Some(&b'\\') && bytes.get(at + 1).copied().is_some_and(is_ascii_punctuation)
}

/// Scans a link destination at `at` and returns its end. A destination may
/// be empty (`[a]()`); the angle-bracket form includes both brackets.
pub(super) fn destination(text: &str, at: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.get(at) == Some(&b'<') {
        let mut i = at + 1;
        loop {
            match bytes.get(i)? {
                b'>' => return Some(i + 1),
                b'<' | b'\n' | b'\r' => return None,
                b'\\' => match bytes.get(i + 1)? {
                    b'\n' | b'\r' => return None,
                    _ => i += 2,
                },
                _ => i += 1,
            }
        }
    }
    let mut depth = 0_usize;
    let mut i = at;
    while let Some(&byte) = bytes.get(i) {
        match byte {
            b'\\' if escapes_next(bytes, i) => i += 2,
            b'(' => {
                depth += 1;
                if depth > MAX_PAREN_DEPTH {
                    return None;
                }
                i += 1;
            }
            b')' if depth == 0 => break,
            b')' => {
                depth -= 1;
                i += 1;
            }
            b if b <= 0x20 || b == 0x7f => break,
            _ => i += 1,
        }
    }
    let empty_before_close = i == at && bytes.get(i) == Some(&b')');
    (depth == 0 && (i > at || empty_before_close)).then_some(i)
}

/// Scans a link title (`"..."`, `'...'` or `(...)`) at `at` and returns its
/// end, after the closing delimiter.
pub(super) fn title(text: &str, at: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let open = *bytes.get(at)?;
    let close = match open {
        b'"' | b'\'' => open,
        b'(' => b')',
        _ => return None,
    };
    let mut i = at + 1;
    loop {
        let byte = *bytes.get(i)?;
        if escapes_next(bytes, i) {
            i += 2;
        } else if byte == close {
            return Some(i + 1);
        } else if byte == b'(' && open == b'(' {
            return None;
        } else {
            i += 1;
        }
    }
}

/// Scans a link label `[...]` at `at` and returns its end, after the `]`.
/// Unescaped brackets are not allowed inside; the label holds at most 999
/// characters.
pub(super) fn label(text: &str, at: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.get(at) != Some(&b'[') {
        return None;
    }
    let mut i = at + 1;
    let mut chars = 0;
    loop {
        let byte = *bytes.get(i)?;
        match byte {
            b']' => return Some(i + 1),
            b'[' => return None,
            _ if escapes_next(bytes, i) => i += 2,
            _ => i += 1,
        }
        // Continuation bytes of a multi-byte character are not characters.
        if byte & 0xc0 != 0x80 {
            chars += 1;
        }
        if chars > MAX_LABEL_CHARS {
            return None;
        }
    }
}

/// Returns `true` when the byte before `at` is whitespace (the condition for
/// a title to follow a destination).
pub(super) fn whitespace_before(text: &str, at: usize) -> bool {
    at.checked_sub(1)
        .and_then(|index| text.as_bytes().get(index))
        .is_some_and(|&byte| is_markup_whitespace(byte))
}

/// Percent-encodes a URL the way the reference implementation does:
/// existing `%XX` escapes and reserved characters are kept, everything else
/// outside `A-Za-z0-9` is encoded as UTF-8 bytes.
pub(crate) fn normalize_uri(uri: &str) -> String {
    const KEEP: &[u8] = b";/?:@&=+$,-_.!~*'()#";
    let bytes = uri.as_bytes();
    let mut out = String::with_capacity(uri.len());
    let mut i = 0;
    while let Some(&byte) = bytes.get(i) {
        let hex_pair = |at: usize| {
            bytes.get(at).is_some_and(u8::is_ascii_hexdigit)
                && bytes.get(at + 1).is_some_and(u8::is_ascii_hexdigit)
        };
        if byte.is_ascii_alphanumeric() || KEEP.contains(&byte) || (byte == b'%' && hex_pair(i + 1))
        {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn destinations() {
        assert_eq!(destination("/url)", 0), Some(4));
        assert_eq!(destination("<a b>)", 0), Some(5));
        assert_eq!(destination(")", 0), Some(0));
        assert_eq!(destination("a(b)c) ", 0), Some(5));
        assert_eq!(destination("a(b ", 0), None);
        assert_eq!(destination("<a\\>)", 0), None);
        assert_eq!(destination("a\\)b)", 0), Some(4));
    }

    #[test]
    fn titles_and_labels() {
        assert_eq!(title("\"a\\\"b\" x", 0), Some(6));
        assert_eq!(title("(a(b))", 0), None);
        assert_eq!(title("'a'", 0), Some(3));
        assert_eq!(label("[a\\]b]c", 0), Some(6));
        assert_eq!(label("[a[b]]", 0), None);
    }

    #[test]
    fn uri_normalisation() {
        assert_eq!(
            normalize_uri("/f\u{f6}\u{f6} bar%20[x]\\"),
            "/f%C3%B6%C3%B6%20bar%20%5Bx%5D%5C"
        );
        assert_eq!(normalize_uri("a%zz"), "a%25zz");
    }
}
