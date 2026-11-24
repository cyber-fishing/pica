//! Autolinks: the CommonMark `<...>` forms (§6.5) and the GFM extended
//! forms (`www.`, `http(s)://`, bare email addresses).

use std::ops::Range;

use super::chars::char_before;
use super::closers::{Closer, CloserMemo};

/// The longest scheme of a `<scheme:...>` autolink.
const MAX_SCHEME: usize = 32;

/// Returns the end of the `<...>` autolink (URI or email) starting at `at`.
pub(super) fn angle_autolink(text: &str, at: usize, closers: &mut CloserMemo) -> Option<usize> {
    if text.as_bytes().get(at) != Some(&b'<') {
        return None;
    }
    let close = closers.find(text, at + 1, Closer::AngleBracket)?;
    let inner = text.get(at + 1..close)?;
    if inner.bytes().any(|b| b <= 0x20 || b == b'<') {
        return None;
    }
    (is_uri(inner) || is_email(inner)).then_some(close + 1)
}

/// Returns `true` for `scheme:` followed by anything without spaces,
/// control characters or angle brackets.
fn is_uri(inner: &str) -> bool {
    let Some(colon) = inner.find(':') else {
        return false;
    };
    let scheme = inner.as_bytes().get(..colon).unwrap_or_default();
    (2..=MAX_SCHEME).contains(&scheme.len())
        && scheme.first().is_some_and(u8::is_ascii_alphabetic)
        && scheme
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-'))
}

/// Characters allowed in the local part of an email autolink.
fn is_email_local(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b".!#$%&'*+/=?^_`{|}~-".contains(&b)
}

/// Returns `true` for a CommonMark email address (§6.5).
fn is_email(inner: &str) -> bool {
    let Some((local, domain)) = inner.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && local.bytes().all(is_email_local)
        && !domain.is_empty()
        && domain.split('.').all(|label| {
            let bytes = label.as_bytes();
            (1..=63).contains(&bytes.len())
                && bytes
                    .iter()
                    .all(|&b| b.is_ascii_alphanumeric() || b == b'-')
                && bytes.first().is_some_and(u8::is_ascii_alphanumeric)
                && bytes.last().is_some_and(u8::is_ascii_alphanumeric)
        })
}

/// Finds the GFM extended autolinks inside the plain text `text[from..to]`.
///
/// `text` before `from` is only consulted to see what precedes a match.
pub(super) fn find_extended(text: &str, from: usize, to: usize) -> Vec<Range<usize>> {
    let mut found: Vec<Range<usize>> = Vec::new();
    let bytes = text.as_bytes();
    let mut at = from;
    while at < to {
        let floor = found.last().map_or(from, |last| last.end);
        let matched = match bytes.get(at) {
            Some(b'@') => extended_email(text, floor, at, to),
            Some(b'w' | b'W' | b'h' | b'H') if at >= floor && boundary_before(text, at) => {
                extended_url(text, at, to)
            }
            _ => None,
        };
        match matched {
            Some(range) if range.start >= floor && range.end > at => {
                at = range.end;
                found.push(range);
            }
            _ => at += 1,
        }
    }
    found
}

/// Returns `true` when an extended URL may start at `at`: at the start of a
/// line, or after whitespace or one of `*`, `_`, `~`, `(`.
fn boundary_before(text: &str, at: usize) -> bool {
    match char_before(text, at) {
        None => true,
        Some(c) => c.is_whitespace() || matches!(c, '*' | '_' | '~' | '('),
    }
}

/// Matches `www.`, `http://` or `https://` followed by a valid domain.
fn extended_url(text: &str, at: usize, to: usize) -> Option<Range<usize>> {
    let window = text.get(at..to)?;
    let prefix = ["www.", "https://", "http://"].into_iter().find(|prefix| {
        window
            .get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
    })?;
    let domain_start = at + prefix.len();
    let domain_len = valid_domain(text.get(domain_start..to)?, prefix == "www.")?;
    let mut end = domain_start + domain_len;
    let bytes = text.as_bytes();
    while end < to
        && bytes
            .get(end)
            .is_some_and(|&b| !b.is_ascii_whitespace() && b != b'<')
    {
        end += 1;
    }
    let end = trim_trailing(text, at, end);
    (end > domain_start).then_some(at..end)
}

/// Returns the length of the valid domain at the start of `rest`: segments
/// of alphanumerics, `_` and `-` separated by periods, with at least one
/// period (for `www.`, the one that is already consumed counts) and no
/// underscore in the last two segments.
fn valid_domain(rest: &str, has_period: bool) -> Option<usize> {
    let bytes = rest.as_bytes();
    let (mut periods, mut underscores_last, mut underscores_before) =
        (usize::from(has_period), 0, 0);
    let mut len = 0;
    while let Some(&b) = bytes.get(len) {
        match b {
            b'_' => underscores_last += 1,
            b'.' => {
                underscores_before = underscores_last;
                underscores_last = 0;
                periods += 1;
            }
            b'-' => {}
            b if b.is_ascii_alphanumeric() => {}
            _ => break,
        }
        len += 1;
    }
    if len == 0 || underscores_last > 0 || underscores_before > 0 || periods == 0 {
        return None;
    }
    Some(len)
}

/// Removes trailing punctuation that is not part of the link (GFM §6.9).
fn trim_trailing(text: &str, start: usize, mut end: usize) -> usize {
    let bytes = text.as_bytes();
    while end > start {
        let Some(&last) = bytes.get(end - 1) else {
            break;
        };
        match last {
            b'?' | b'!' | b'.' | b',' | b':' | b'*' | b'_' | b'~' | b'\'' | b'"' => end -= 1,
            b';' => {
                // A trailing `&entity;` is not part of the link.
                let mut name = end - 1;
                while name > start && bytes.get(name - 1).is_some_and(u8::is_ascii_alphabetic) {
                    name -= 1;
                }
                if name > start && name < end - 1 && bytes.get(name - 1) == Some(&b'&') {
                    end = name - 1;
                } else {
                    end -= 1;
                }
            }
            b')' => {
                let window = bytes.get(start..end).unwrap_or_default();
                let opening = window.iter().filter(|&&b| b == b'(').count();
                let closing = window.iter().filter(|&&b| b == b')').count();
                if closing <= opening {
                    break;
                }
                end -= 1;
            }
            _ => break,
        }
    }
    end
}

/// Matches an email address around the `@` at `at`, looking back no further
/// than `floor` and forward no further than `to`.
fn extended_email(text: &str, floor: usize, at: usize, to: usize) -> Option<Range<usize>> {
    let bytes = text.as_bytes();
    let mut start = at;
    while start > floor
        && bytes
            .get(start - 1)
            .is_some_and(|&b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'+' | b'-' | b'_'))
    {
        start -= 1;
    }
    if start == at {
        return None;
    }
    let mut end = at + 1;
    let mut periods = 0;
    while end < to {
        match bytes.get(end) {
            Some(b) if b.is_ascii_alphanumeric() => {}
            Some(b'.')
                if bytes.get(end + 1).is_some_and(u8::is_ascii_alphanumeric) && end + 1 < to =>
            {
                periods += 1;
            }
            Some(b'-' | b'_') => {}
            _ => break,
        }
        end += 1;
    }
    let end = trim_trailing(text, start, end);
    let last_ok = bytes
        .get(end.wrapping_sub(1))
        .is_some_and(|&b| b.is_ascii_alphabetic() || b == b'.');
    (end > at + 2 && periods > 0 && last_ok && at + 1 < end).then_some(start..end)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ext(text: &str) -> Vec<&str> {
        find_extended(text, 0, text.len())
            .into_iter()
            .map(|r| &text[r])
            .collect()
    }

    #[test]
    fn angle_autolinks() {
        assert_eq!(
            angle_autolink("<http://a.b>", 0, &mut CloserMemo::default()),
            Some(12)
        );
        assert_eq!(
            angle_autolink("<ab:c>", 0, &mut CloserMemo::default()),
            Some(6)
        );
        assert_eq!(
            angle_autolink("<m:abc>", 0, &mut CloserMemo::default()),
            None
        );
        assert_eq!(
            angle_autolink("<foo@bar.example.com>", 0, &mut CloserMemo::default()),
            Some(21)
        );
        assert_eq!(
            angle_autolink("<http://a b>", 0, &mut CloserMemo::default()),
            None
        );
        assert_eq!(angle_autolink("<a:b>", 0, &mut CloserMemo::default()), None);
        assert_eq!(
            angle_autolink("<foo\\+@bar.example.com>", 0, &mut CloserMemo::default()),
            None
        );
    }

    #[test]
    fn extended_autolinks() {
        assert_eq!(
            ext("visit www.commonmark.org/help now"),
            ["www.commonmark.org/help"]
        );
        assert_eq!(ext("see www.commonmark.org."), ["www.commonmark.org"]);
        assert_eq!(
            ext("(www.google.com/search?q=Markup+(business))"),
            ["www.google.com/search?q=Markup+(business)"]
        );
        assert_eq!(ext("https://example.com/a&amp;"), ["https://example.com/a"]);
        assert_eq!(ext("mail foo@bar.baz now"), ["foo@bar.baz"]);
        assert_eq!(ext("a.b-c_d@a.b-"), Vec::<&str>::new());
        assert_eq!(ext("xwww.example.com"), Vec::<&str>::new());
        assert_eq!(ext("www.a_b.com"), Vec::<&str>::new());
    }
}
