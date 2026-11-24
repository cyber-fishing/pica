//! Link reference definitions (CommonMark §4.7).
//!
//! Definitions are recognised at the start of a paragraph's content when the
//! paragraph closes (or when a setext underline is tested against it). The
//! parser works on the paragraph lines flattened into one string, each line
//! (after its container prefix) followed by `\n`.

use std::ops::Range;

use crate::refs::{LinkDefinition, normalize_label};

/// The maximum number of characters inside a link label.
const MAX_LABEL_CHARS: usize = 999;

/// One recognised definition, as ranges of the flattened paragraph text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Definition {
    /// The first byte of the label (`[`).
    pub start: usize,
    /// The label including its brackets.
    pub label: Range<usize>,
    /// The destination, including `<` `>` when present.
    pub destination: Range<usize>,
    /// The title including its delimiters.
    pub title: Option<Range<usize>>,
    /// One past the `\n` that ends the definition.
    pub end: usize,
    /// The definition as stored in the reference index.
    pub value: LinkDefinition,
}

/// Parses consecutive definitions from the start of `text`.
pub(super) fn parse_definitions(text: &str) -> Vec<Definition> {
    let mut definitions = Vec::new();
    let mut position = 0;
    while let Some(definition) = parse_definition(text, skip_spaces(text, position)) {
        position = definition.end;
        definitions.push(definition);
    }
    definitions
}

/// Returns `true` when `text` starts with a definition candidate at all.
pub(super) fn may_start_definition(first_line: &str) -> bool {
    first_line.trim_start_matches([' ', '\t']).starts_with('[')
}

fn byte(text: &str, index: usize) -> Option<u8> {
    text.as_bytes().get(index).copied()
}

fn skip_spaces(text: &str, mut index: usize) -> usize {
    while matches!(byte(text, index), Some(b' ' | b'\t')) {
        index += 1;
    }
    index
}

/// Skips spaces and tabs with at most one line ending among them.
fn skip_spaces_and_newline(text: &str, index: usize) -> usize {
    let index = skip_spaces(text, index);
    if byte(text, index) == Some(b'\n') {
        skip_spaces(text, index + 1)
    } else {
        index
    }
}

/// Returns the index after the line ending when only spaces and tabs remain
/// on the line at `index`.
fn at_line_end(text: &str, index: usize) -> Option<usize> {
    let index = skip_spaces(text, index);
    match byte(text, index) {
        None => Some(index),
        Some(b'\n') => Some(index + 1),
        Some(_) => None,
    }
}

/// Returns the index after the closing `]` of a link label at `start`.
fn parse_label(text: &str, start: usize) -> Option<usize> {
    if byte(text, start) != Some(b'[') {
        return None;
    }
    let mut chars = text.get(start + 1..)?.char_indices();
    let mut count = 0;
    while let Some((index, c)) = chars.next() {
        match c {
            ']' => return (count <= MAX_LABEL_CHARS).then_some(start + 1 + index + 1),
            '[' => return None,
            '\\' => {
                chars.next()?;
                count += 2;
            }
            _ => count += 1,
        }
        if count > MAX_LABEL_CHARS {
            return None;
        }
    }
    None
}

/// Parses a link destination at `start`; returns its full range and the
/// range of its value (without angle brackets).
fn parse_destination(text: &str, start: usize) -> Option<(Range<usize>, Range<usize>)> {
    let rest = text.get(start..)?;
    if rest.starts_with('<') {
        let mut chars = rest.char_indices().skip(1);
        while let Some((index, c)) = chars.next() {
            match c {
                '>' => return Some((start..start + index + 1, start + 1..start + index)),
                '<' | '\n' => return None,
                // The guard consumes the escaped character either way.
                '\\' if chars.next().is_some_and(|(_, next)| next == '\n') => return None,
                _ => {}
            }
        }
        return None;
    }
    let bytes = rest.as_bytes();
    let mut depth = 0_usize;
    let mut index = 0;
    while let Some(&b) = bytes.get(index) {
        match b {
            b'\\' if bytes.get(index + 1).is_some_and(u8::is_ascii_punctuation) => index += 2,
            b'(' => {
                depth += 1;
                index += 1;
            }
            b')' if depth == 0 => break,
            b')' => {
                depth -= 1;
                index += 1;
            }
            b if b <= b' ' || b == 0x7f => break,
            _ => index += 1,
        }
    }
    (index > 0 && depth == 0).then(|| (start..start + index, start..start + index))
}

/// Parses a link title at `start` and returns the index after it.
fn parse_title(text: &str, start: usize) -> Option<usize> {
    let close = match byte(text, start)? {
        b'"' => b'"',
        b'\'' => b'\'',
        b'(' => b')',
        _ => return None,
    };
    let opener = byte(text, start)?;
    let bytes = text.as_bytes();
    let mut index = start + 1;
    while let Some(&b) = bytes.get(index) {
        if b == b'\\' && bytes.get(index + 1).is_some() {
            index += 2;
            continue;
        }
        if b == close {
            return Some(index + 1);
        }
        if opener == b'(' && b == b'(' {
            return None;
        }
        index += 1;
    }
    None
}

/// Removes the indentation of continuation lines from a title value.
fn title_value(raw: &str) -> String {
    let mut value = String::with_capacity(raw.len());
    for (index, line) in raw.split('\n').enumerate() {
        if index > 0 {
            value.push('\n');
            value.push_str(line.trim_start_matches([' ', '\t']));
        } else {
            value.push_str(line);
        }
    }
    value
}

/// Parses one definition whose label starts at `start`.
fn parse_definition(text: &str, start: usize) -> Option<Definition> {
    let label_end = parse_label(text, start)?;
    if byte(text, label_end) != Some(b':') {
        return None;
    }
    let destination_start = skip_spaces_and_newline(text, label_end + 1);
    let (destination, value) = parse_destination(text, destination_start)?;
    let before_title = destination.end;
    let title_start = skip_spaces_and_newline(text, before_title);
    let mut title = None;
    if title_start != before_title {
        title = parse_title(text, title_start).map(|end| title_start..end);
    }
    let end = match title
        .as_ref()
        .and_then(|title| at_line_end(text, title.end))
    {
        Some(end) => Some(end),
        None => {
            title = None;
            at_line_end(text, before_title)
        }
    }?;
    let label = normalize_label(text.get(start + 1..label_end - 1)?);
    if label.is_empty() {
        return None;
    }
    let title_text = match &title {
        Some(range) => Some(title_value(text.get(range.start + 1..range.end - 1)?)),
        None => None,
    };
    Some(Definition {
        start,
        label: start..label_end,
        value: LinkDefinition {
            label,
            destination: text.get(value)?.to_owned(),
            title: title_text,
        },
        destination,
        title,
        end,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values(text: &str) -> Vec<(String, String, Option<String>, usize)> {
        parse_definitions(text)
            .into_iter()
            .map(|d| (d.value.label, d.value.destination, d.value.title, d.end))
            .collect()
    }

    #[test]
    fn single_and_multiline_definitions() {
        assert_eq!(
            values("[Foo]: /url \"title\"\n"),
            vec![("FOO".into(), "/url".into(), Some("title".into()), 20)]
        );
        assert_eq!(
            values("[foo]:\n<my url>\n'the\n  title'\nrest\n"),
            vec![("FOO".into(), "my url".into(), Some("the\ntitle".into()), 30)]
        );
        assert_eq!(values("[a]: /a\n[b]: /b\nc\n").len(), 2);
    }

    #[test]
    fn titles_on_the_next_line_are_optional() {
        assert_eq!(
            values("[foo]: /url\n\"title\" ok\n"),
            vec![("FOO".into(), "/url".into(), None, 12)]
        );
        assert!(values("[foo]: /url \"title\" ok\n").is_empty());
        assert!(values("[foo]:\n").is_empty());
        assert!(values("[]: /url\n").is_empty());
        assert!(values("[ \n ]: /url\n").is_empty());
        assert!(values("[foo]: <bar>(baz)\n").is_empty());
        assert!(values("[a]: /x(y\n").is_empty());
    }
}
