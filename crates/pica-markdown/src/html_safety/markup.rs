//! A small, total tokenizer for HTML tags and other markup constructs.
//!
//! This is an HTML tag scanner and nothing else: it never looks at Markdown
//! and follows the tag-level rules of the HTML tokenizer (what ends a tag,
//! where attributes start and stop) closely enough that the extents it finds
//! are the extents a browser finds. Every function accepts any input.

use std::ops::Range;

/// One attribute of a start or end tag.
pub(super) struct Attribute {
    /// The whole attribute: name, `=` and value including its quotes.
    pub range: Range<usize>,
    /// The attribute name, ASCII lower-cased.
    pub name: String,
    /// The value without its quotes; `None` when the attribute has none.
    pub value: Option<Range<usize>>,
}

/// A start or end tag.
pub(super) struct Tag {
    /// From the `<` to just after the `>` (or to the end of the text when the
    /// tag is not terminated).
    pub range: Range<usize>,
    /// The tag name, ASCII lower-cased.
    pub name: String,
    /// `true` for `</name ...>`.
    pub closing: bool,
    /// The attributes in source order.
    pub attributes: Vec<Attribute>,
    /// `false` when the text ends before the closing `>`.
    pub terminated: bool,
}

/// A markup construct that starts with `<`.
pub(super) enum Markup {
    /// A complete comment; the text after `end` is outside it.
    Comment { end: usize },
    /// A `<!--` that no `-->` or `--!>` ever ends: a browser would read the
    /// rest of the page as comment.
    UnterminatedComment,
    /// A start or end tag.
    Tag(Tag),
    /// A processing instruction, declaration, CDATA section or bogus
    /// comment, which browsers treat as markup of no allowed kind.
    Other { end: usize, name: String },
}

/// Returns `true` for the whitespace that separates tag parts in HTML.
pub(super) fn is_html_whitespace(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | 0x0c)
}

/// Remembers what earlier scans proved, so that no construct rescans the
/// rest of the fragment once per occurrence.
#[derive(Default)]
pub(super) struct Memo {
    /// No comment terminator exists after some earlier `<!--`, hence none
    /// exists after any later one.
    comment_end_missing: bool,
}

/// Classifies the `<` at byte `lt`; `None` means it is plain text.
///
/// A `<` or `</` that ends the text is reported as markup: followed by more
/// text it would start a tag or a bogus comment.
pub(super) fn parse_markup(text: &str, lt: usize, memo: &mut Memo) -> Option<Markup> {
    let bytes = text.as_bytes();
    let Some(&next) = bytes.get(lt + 1) else {
        return Some(Markup::Other {
            end: lt + 1,
            name: "<".to_owned(),
        });
    };
    match next {
        b'!' => Some(bang(text, lt, memo)),
        b'?' => Some(other_until_gt(text, lt + 2, "?")),
        b'/' => match bytes.get(lt + 2) {
            Some(byte) if byte.is_ascii_alphabetic() => Some(Markup::Tag(tag(text, lt, true))),
            Some(b'>') => Some(Markup::Other {
                end: lt + 3,
                name: "/".to_owned(),
            }),
            Some(_) => Some(other_until_gt(text, lt + 2, "/")),
            None => Some(Markup::Other {
                end: lt + 2,
                name: "/".to_owned(),
            }),
        },
        byte if byte.is_ascii_alphabetic() => Some(Markup::Tag(tag(text, lt, false))),
        _ => None,
    }
}

/// Finds the first `</name` at or after `from` that is followed by
/// whitespace, `/` or `>`, ignoring ASCII case; returns where it starts.
pub(super) fn find_end_tag(text: &str, from: usize, name: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut at = from;
    while let Some(found) = text.get(at..)?.find("</") {
        let start = at + found;
        let name_end = start + 2 + name.len();
        let candidate = bytes.get(start + 2..name_end)?;
        if candidate.eq_ignore_ascii_case(name.as_bytes())
            && bytes
                .get(name_end)
                .is_some_and(|&byte| is_html_whitespace(byte) || byte == b'/' || byte == b'>')
        {
            return Some(start);
        }
        at = start + 2;
    }
    None
}

/// One forward scan for the first `-->` or `--!>`; returns the offset just
/// after it.
fn comment_end(body: &[u8]) -> Option<usize> {
    let mut at = 0;
    while let Some(&byte) = body.get(at) {
        if byte == b'-' && body.get(at + 1) == Some(&b'-') {
            match (body.get(at + 2), body.get(at + 3)) {
                (Some(b'>'), _) => return Some(at + 3),
                (Some(b'!'), Some(b'>')) => return Some(at + 4),
                _ => {}
            }
        }
        at += 1;
    }
    None
}

fn other_until_gt(text: &str, from: usize, name: &str) -> Markup {
    let end = text
        .get(from..)
        .and_then(|rest| rest.find('>'))
        .map_or(text.len(), |close| from + close + 1);
    Markup::Other {
        end,
        name: name.to_owned(),
    }
}

/// `<!--` comments, `<![CDATA[`, `<!DOCTYPE` and other `<!` constructs.
fn bang(text: &str, lt: usize, memo: &mut Memo) -> Markup {
    let rest = text.get(lt..).unwrap_or_default();
    if let Some(body) = rest.strip_prefix("<!--") {
        if body.starts_with('>') {
            return Markup::Comment { end: lt + 5 };
        }
        if body.starts_with("->") {
            return Markup::Comment { end: lt + 6 };
        }
        if !memo.comment_end_missing {
            if let Some(end) = comment_end(body.as_bytes()) {
                return Markup::Comment { end: lt + 4 + end };
            }
            memo.comment_end_missing = true;
        }
        return Markup::UnterminatedComment;
    }
    let letters: String = text
        .get(lt + 2..)
        .unwrap_or_default()
        .chars()
        .take_while(char::is_ascii_alphabetic)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    let name = if rest.starts_with("<![CDATA[") {
        "![cdata[".to_owned()
    } else {
        format!("!{letters}")
    };
    other_until_gt(text, lt + 2, &name)
}

/// Parses a start or end tag whose name starts right after `<` (or `</`).
fn tag(text: &str, lt: usize, closing: bool) -> Tag {
    let bytes = text.as_bytes();
    let name_start = lt + if closing { 2 } else { 1 };
    let name_end = scan_while(bytes, name_start, |b| {
        !is_html_whitespace(b) && b != b'/' && b != b'>'
    });
    let name = text
        .get(name_start..name_end)
        .unwrap_or_default()
        .to_ascii_lowercase();
    let mut attributes = Vec::new();
    let mut at = name_end;
    loop {
        at = scan_while(bytes, at, |b| is_html_whitespace(b) || b == b'/');
        match bytes.get(at) {
            None => return finish(lt, text.len(), name, closing, attributes, false),
            Some(b'>') => return finish(lt, at + 1, name, closing, attributes, true),
            Some(_) => {}
        }
        let start = at;
        // The first character belongs to the name even when it is `=`.
        let name_end = scan_while(bytes, at + 1, |b| {
            !is_html_whitespace(b) && !matches!(b, b'/' | b'>' | b'=')
        });
        let attr_name = text
            .get(start..name_end)
            .unwrap_or_default()
            .to_ascii_lowercase();
        let after_space = scan_while(bytes, name_end, is_html_whitespace);
        if bytes.get(after_space) != Some(&b'=') {
            attributes.push(Attribute {
                range: start..name_end,
                name: attr_name,
                value: None,
            });
            at = name_end;
            continue;
        }
        let value_start = scan_while(bytes, after_space + 1, is_html_whitespace);
        let (value, end) = match bytes.get(value_start).copied() {
            None => return finish(lt, text.len(), name, closing, attributes, false),
            Some(quote @ (b'"' | b'\'')) => {
                let inner = value_start + 1;
                match bytes
                    .get(inner..)
                    .and_then(|b| b.iter().position(|&x| x == quote))
                {
                    Some(close) => (Some(inner..inner + close), inner + close + 1),
                    None => return finish(lt, text.len(), name, closing, attributes, false),
                }
            }
            Some(b'>') => (None, value_start),
            Some(_) => {
                let end = scan_while(bytes, value_start, |b| !is_html_whitespace(b) && b != b'>');
                (Some(value_start..end), end)
            }
        };
        attributes.push(Attribute {
            range: start..end,
            name: attr_name,
            value,
        });
        at = end;
    }
}

fn finish(
    lt: usize,
    end: usize,
    name: String,
    closing: bool,
    attributes: Vec<Attribute>,
    terminated: bool,
) -> Tag {
    Tag {
        range: lt..end,
        name,
        closing,
        attributes,
        terminated,
    }
}

/// Returns the first index at or after `from` whose byte fails `keep`.
fn scan_while(bytes: &[u8], from: usize, keep: impl Fn(u8) -> bool) -> usize {
    let mut at = from;
    while bytes.get(at).copied().is_some_and(&keep) {
        at += 1;
    }
    at
}
