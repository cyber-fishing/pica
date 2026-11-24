//! Raw inline HTML (CommonMark §6.6): open and closing tags, comments,
//! processing instructions, declarations and CDATA sections.

use super::chars::is_markup_whitespace;
use super::closers::{Closer, CloserMemo};

/// Returns the end of the raw HTML construct starting with the `<` at `at`.
pub(super) fn inline_html(text: &str, at: usize, closers: &mut CloserMemo) -> Option<usize> {
    let bytes = text.as_bytes();
    match *bytes.get(at + 1)? {
        b'/' => closing_tag(bytes, at + 2),
        b'?' => closers
            .find(text, at + 2, Closer::ProcessingInstruction)
            .map(|close| close + 2),
        b'!' => bang_construct(text, at, closers),
        first if first.is_ascii_alphabetic() => open_tag(bytes, at + 1),
        _ => None,
    }
}

fn skip_whitespace(bytes: &[u8], mut at: usize) -> usize {
    while bytes.get(at).copied().is_some_and(is_markup_whitespace) {
        at += 1;
    }
    at
}

/// Returns the end of a tag name starting at `at`: a letter followed by
/// letters, digits and hyphens.
fn tag_name_end(bytes: &[u8], at: usize) -> Option<usize> {
    if !bytes.get(at)?.is_ascii_alphabetic() {
        return None;
    }
    let mut end = at + 1;
    while bytes
        .get(end)
        .is_some_and(|&b| b.is_ascii_alphanumeric() || b == b'-')
    {
        end += 1;
    }
    Some(end)
}

fn closing_tag(bytes: &[u8], at: usize) -> Option<usize> {
    let name_end = tag_name_end(bytes, at)?;
    let at = skip_whitespace(bytes, name_end);
    (bytes.get(at) == Some(&b'>')).then_some(at + 1)
}

/// Returns the end of an attribute value starting at `at`.
fn attribute_value_end(bytes: &[u8], at: usize) -> Option<usize> {
    match *bytes.get(at)? {
        quote @ (b'"' | b'\'') => {
            let close = bytes.get(at + 1..)?.iter().position(|&b| b == quote)?;
            Some(at + 1 + close + 1)
        }
        _ => {
            let len = bytes
                .get(at..)?
                .iter()
                .take_while(|&&b| {
                    !is_markup_whitespace(b)
                        && !matches!(b, b'"' | b'\'' | b'=' | b'<' | b'>' | b'`')
                        && b > 0x20
                })
                .count();
            (len > 0).then_some(at + len)
        }
    }
}

fn open_tag(bytes: &[u8], at: usize) -> Option<usize> {
    let mut at = tag_name_end(bytes, at)?;
    loop {
        let after_space = skip_whitespace(bytes, at);
        match bytes.get(after_space) {
            Some(b'>') => return Some(after_space + 1),
            Some(b'/') if bytes.get(after_space + 1) == Some(&b'>') => {
                return Some(after_space + 2);
            }
            _ => {}
        }
        // Every attribute is introduced by whitespace.
        if after_space == at {
            return None;
        }
        let first = *bytes.get(after_space)?;
        if !(first.is_ascii_alphabetic() || matches!(first, b'_' | b':')) {
            return None;
        }
        at = after_space + 1;
        while bytes
            .get(at)
            .is_some_and(|&b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-'))
        {
            at += 1;
        }
        let equals = skip_whitespace(bytes, at);
        if bytes.get(equals) == Some(&b'=') {
            at = attribute_value_end(bytes, skip_whitespace(bytes, equals + 1))?;
        }
    }
}

/// `<!-- ... -->`, `<![CDATA[ ... ]]>` and `<!DECLARATION ...>`.
fn bang_construct(text: &str, at: usize, closers: &mut CloserMemo) -> Option<usize> {
    let rest = text.get(at..)?;
    if rest.starts_with("<!-->") {
        return Some(at + 5);
    }
    if rest.starts_with("<!--->") {
        return Some(at + 6);
    }
    if rest.starts_with("<!--") {
        return closers
            .find(text, at + 4, Closer::Comment)
            .map(|close| close + 3);
    }
    if rest.starts_with("<![CDATA[") {
        return closers
            .find(text, at + 9, Closer::Cdata)
            .map(|close| close + 3);
    }
    let body = rest.strip_prefix("<!")?;
    let letters = body.bytes().take_while(u8::is_ascii_alphabetic).count();
    let after = body.as_bytes().get(letters).copied()?;
    if letters == 0 || !is_markup_whitespace(after) {
        return None;
    }
    let close = closers.find(text, at + 2 + letters, Closer::AngleBracket)?;
    Some(close + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn end(text: &str) -> Option<usize> {
        inline_html(text, 0, &mut CloserMemo::default())
    }

    #[test]
    fn tags() {
        assert_eq!(end("<a><bab><c2c>"), Some(3));
        assert_eq!(end("<a  /><b2\ndata=\"foo\" >"), Some(6));
        assert_eq!(end("</a >"), Some(5));
        assert_eq!(end("<a h*#ref=\"hi\">"), None);
        assert_eq!(end("<a href='b'c>"), None);
        assert_eq!(end("<33>"), None);
    }

    #[test]
    fn other_constructs() {
        assert_eq!(end("<!-- x -->y"), Some(10));
        assert_eq!(end("<!-->"), Some(5));
        assert_eq!(end("<!--->"), Some(6));
        assert_eq!(end("<!-- a -- b -->"), Some(15));
        assert_eq!(end("<?php x ?>"), Some(10));
        assert_eq!(end("<!ELEMENT br EMPTY>"), Some(19));
        assert_eq!(end("<![CDATA[>&<]]>"), Some(15));
        assert_eq!(end("<!-- not closed"), None);
    }
}
