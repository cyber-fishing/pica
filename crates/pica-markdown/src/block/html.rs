//! HTML blocks: the seven start conditions and five end conditions of
//! CommonMark §4.6, and the tag grammar of §6.6 that condition 7 needs.

use pica_buffer::TextSource;

use super::open::OpenKind;
use super::{Parser, Step};
use crate::text::{Cursor, is_blank};

/// Tag names of start condition 1.
const VERBATIM_TAGS: [&str; 4] = ["pre", "script", "style", "textarea"];

/// Tag names of start condition 6 (CommonMark 0.31.2).
const BLOCK_TAGS: [&str; 62] = [
    "address",
    "article",
    "aside",
    "base",
    "basefont",
    "blockquote",
    "body",
    "caption",
    "center",
    "col",
    "colgroup",
    "dd",
    "details",
    "dialog",
    "dir",
    "div",
    "dl",
    "dt",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "frame",
    "frameset",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "head",
    "header",
    "hr",
    "html",
    "iframe",
    "legend",
    "li",
    "link",
    "main",
    "menu",
    "menuitem",
    "nav",
    "noframes",
    "ol",
    "optgroup",
    "option",
    "p",
    "param",
    "search",
    "section",
    "summary",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "title",
    "tr",
    "track",
    "ul",
];

/// Returns `true` for a space or tab (the whitespace allowed inside a tag
/// that fits on one line).
fn is_ws(byte: u8) -> bool {
    byte == b' ' || byte == b'\t'
}

/// Returns the length of the tag name at the start of `text`.
fn tag_name_len(text: &[u8]) -> usize {
    match text.first() {
        Some(first) if first.is_ascii_alphabetic() => {
            1 + text
                .iter()
                .skip(1)
                .take_while(|b| b.is_ascii_alphanumeric() || **b == b'-')
                .count()
        }
        _ => 0,
    }
}

/// Returns `true` when `name` equals one of `names`, ignoring ASCII case.
fn is_one_of(name: &[u8], names: &[&str]) -> bool {
    names
        .iter()
        .any(|candidate| candidate.as_bytes().eq_ignore_ascii_case(name))
}

/// Returns the number of leading spaces and tabs in `text`.
fn ws_len(text: &[u8]) -> usize {
    text.iter().take_while(|b| is_ws(**b)).count()
}

/// Returns the length of an attribute value at the start of `text`.
fn attribute_value_len(text: &[u8]) -> usize {
    match text.first() {
        Some(&quote @ (b'"' | b'\'')) => text
            .iter()
            .skip(1)
            .position(|&b| b == quote)
            .map_or(0, |end| end + 2),
        _ => text
            .iter()
            .take_while(|&&b| {
                !matches!(
                    b,
                    b' ' | b'\t' | b'\n' | b'\r' | b'"' | b'\'' | b'=' | b'<' | b'>' | b'`'
                )
            })
            .count(),
    }
}

/// Returns the length of a complete open tag at the start of `text`.
fn open_tag_len(text: &[u8]) -> Option<usize> {
    let mut at = 1 + tag_name_len(text.get(1..)?);
    if at == 1 {
        return None;
    }
    loop {
        let rest = text.get(at..)?;
        let space = ws_len(rest);
        let name = match rest.get(space) {
            Some(b) if space > 0 && (b.is_ascii_alphabetic() || *b == b'_' || *b == b':') => {
                1 + rest
                    .iter()
                    .skip(space + 1)
                    .take_while(|b| {
                        b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-')
                    })
                    .count()
            }
            _ => break,
        };
        at += space + name;
        let rest = text.get(at..)?;
        let before_equals = ws_len(rest);
        if rest.get(before_equals) == Some(&b'=') {
            let after = rest.get(before_equals + 1..)?;
            let space = ws_len(after);
            let value = attribute_value_len(after.get(space..)?);
            if value == 0 {
                return None;
            }
            at += before_equals + 1 + space + value;
        }
    }
    at += ws_len(text.get(at..)?);
    if text.get(at) == Some(&b'/') {
        at += 1;
    }
    (text.get(at) == Some(&b'>')).then_some(at + 1)
}

/// Returns the length of a complete closing tag at the start of `text`.
fn closing_tag_len(text: &[u8]) -> Option<usize> {
    let name = tag_name_len(text.get(2..)?);
    if !text.starts_with(b"</") || name == 0 {
        return None;
    }
    let at = 2 + name;
    let at = at + ws_len(text.get(at..)?);
    (text.get(at) == Some(&b'>')).then_some(at + 1)
}

/// Returns the HTML block start condition (1–7) that `rest` (beginning with
/// `<`) satisfies. Condition 7 is only allowed when it cannot interrupt a
/// paragraph.
fn start_condition(rest: &str, allow_seven: bool) -> Option<u8> {
    let bytes = rest.as_bytes();
    let after_name = |start: usize| -> (usize, Option<u8>) {
        let name = tag_name_len(bytes.get(start..).unwrap_or_default());
        (name, bytes.get(start + name).copied())
    };
    let (name, next) = after_name(1);
    if is_one_of(bytes.get(1..1 + name).unwrap_or_default(), &VERBATIM_TAGS)
        && matches!(next, None | Some(b' ' | b'\t' | b'>'))
    {
        return Some(1);
    }
    if rest.starts_with("<!--") {
        return Some(2);
    }
    if rest.starts_with("<?") {
        return Some(3);
    }
    if bytes.get(1) == Some(&b'!') && bytes.get(2).is_some_and(u8::is_ascii_alphabetic) {
        return Some(4);
    }
    if rest.starts_with("<![CDATA[") {
        return Some(5);
    }
    let start = if bytes.get(1) == Some(&b'/') { 2 } else { 1 };
    let (name, next) = after_name(start);
    let tag = bytes.get(start..start + name).unwrap_or_default();
    if is_one_of(tag, &BLOCK_TAGS) {
        let rest_after = bytes.get(start + name..).unwrap_or_default();
        if matches!(next, None | Some(b' ' | b'\t' | b'>')) || rest_after.starts_with(b"/>") {
            return Some(6);
        }
    }
    if allow_seven && name > 0 && !is_one_of(tag, &VERBATIM_TAGS) {
        let len = if start == 2 {
            closing_tag_len(bytes)
        } else {
            open_tag_len(bytes)
        };
        if len.is_some_and(|len| is_blank(rest.get(len..).unwrap_or_default())) {
            return Some(7);
        }
    }
    None
}

/// Returns `true` when `line` satisfies the end condition of `kind` (1–5).
fn ends_block(kind: u8, line: &str) -> bool {
    match kind {
        1 => {
            let lower = line.to_ascii_lowercase();
            VERBATIM_TAGS
                .iter()
                .any(|tag| lower.contains(&format!("</{tag}>")))
        }
        2 => line.contains("-->"),
        3 => line.contains("?>"),
        4 => line.contains('>'),
        5 => line.contains("]]>"),
        _ => false,
    }
}

impl<S: TextSource + ?Sized> Parser<'_, S> {
    pub(super) fn start_html_block(&mut self, container: usize, cur: &mut Cursor<'_>) -> Step {
        if cur.indented || cur.byte(cur.next_nonspace) != Some(b'<') {
            return Step::No;
        }
        let tip_is_paragraph = matches!(
            self.stack.last().map(|tip| &tip.kind),
            Some(OpenKind::Paragraph(_))
        );
        let maybe_lazy = !self.all_closed && !cur.blank && tip_is_paragraph;
        let in_paragraph = matches!(self.kind_at(container), Some(OpenKind::Paragraph(_)));
        let Some(kind) = start_condition(
            cur.rest_from(cur.next_nonspace),
            !in_paragraph && !maybe_lazy,
        ) else {
            return Step::No;
        };
        self.close_unmatched();
        self.add_child(OpenKind::Html(kind));
        self.add_html_line(cur, kind);
        Step::LineDone
    }

    /// Adds a line to the open HTML block at the tip and closes the block when
    /// the line satisfies its end condition.
    pub(super) fn add_html_line(&mut self, cur: &Cursor<'_>, kind: u8) {
        let ends = ends_block(kind, cur.rest_from(cur.offset));
        let line = self.rest_of_line(cur);
        if let Some(tip) = self.stack.last_mut() {
            tip.children.extend(line);
        }
        if ends {
            self.finalize_top();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_conditions() {
        assert_eq!(start_condition("<script>", true), Some(1));
        assert_eq!(start_condition("<PRE", true), Some(1));
        assert_eq!(start_condition("<!-- x", true), Some(2));
        assert_eq!(start_condition("<?php", true), Some(3));
        assert_eq!(start_condition("<!DOCTYPE html>", true), Some(4));
        assert_eq!(start_condition("<![CDATA[", true), Some(5));
        assert_eq!(start_condition("</div>", false), Some(6));
        assert_eq!(start_condition("<div/>", false), Some(6));
        assert_eq!(
            start_condition("<a href=\"x\" b c='d' e=f/>  ", true),
            Some(7)
        );
        assert_eq!(start_condition("</custom-tag >", true), Some(7));
        assert_eq!(start_condition("<a>", false), None);
        assert_eq!(start_condition("<a> b", true), None);
        assert_eq!(start_condition("<a href=>", true), None);
        assert_eq!(start_condition("</pre>", true), None);
        assert_eq!(start_condition("<divx>", true), Some(7));
    }

    #[test]
    fn end_conditions() {
        assert!(ends_block(1, "x</SCRIPT> y"));
        assert!(!ends_block(1, "</scrip>"));
        assert!(ends_block(2, "-->"));
        assert!(ends_block(4, ">"));
        assert!(!ends_block(6, "anything"));
    }
}
