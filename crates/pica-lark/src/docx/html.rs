//! The XML-like tags Feishu writes for content Markdown cannot express: their
//! names and attributes. [`tags`] scans the text for `<`, skipping the
//! literal spans `pica-markdown`'s CST marks opaque (code, math, autolinks,
//! link destinations and titles, front matter), backslash-escaped `<` and
//! HTML comments; Markdown structure itself always comes from the CST.

use std::ops::Range;

use super::syntax::Scan;

/// One opening, closing or self-closing tag.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Tag {
    /// Lowercase tag name.
    pub name: String,
    /// Span of the whole tag.
    pub range: Range<usize>,
    /// `</name>`.
    pub closing: bool,
    /// Attributes in order; a bare attribute has an empty value.
    pub attributes: Vec<(String, String)>,
}

impl Tag {
    /// The non-empty value of `key`.
    pub(super) fn get(&self, key: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.as_str())
            .filter(|value| !value.is_empty())
    }
}

/// An element from its opening to its closing tag.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Element {
    /// Opening tag.
    pub open: Tag,
    /// Tags strictly inside.
    pub inner: Vec<Tag>,
    /// From the opening tag's start to the closing tag's end.
    pub range: Range<usize>,
}

/// Every tag outside the literal spans of `scan`, in order: raw HTML nodes
/// and the XML-like tags Feishu writes that CommonMark does not call HTML
/// (`<chat_card/>`). Backslash-escaped `<` and comments are skipped.
pub(super) fn tags(text: &str, scan: &Scan) -> Vec<Tag> {
    let mut found = Vec::new();
    let mut cursor = 0;
    while let Some(offset) = text[cursor..].find('<') {
        let start = cursor + offset;
        cursor = start + 1;
        if scan.is_opaque(start) || escaped(text, start) {
            continue;
        }
        if text[start..].starts_with("<!--") {
            cursor = text[start..]
                .find("-->")
                .map_or(text.len(), |end| start + end + 3);
            continue;
        }
        if let Some(tag) = parse_tag(text, start, text.len()) {
            cursor = tag.range.end;
            found.push(tag);
        }
    }
    found
}

fn escaped(text: &str, at: usize) -> bool {
    text[..at]
        .bytes()
        .rev()
        .take_while(|&byte| byte == b'\\')
        .count()
        % 2
        == 1
}

/// Elements named `name` (lowercase); an opening tag without a closing one
/// is not an element.
pub(super) fn elements(tags: &[Tag], name: &str) -> Vec<Element> {
    let mut found = Vec::new();
    let mut index = 0;
    while index < tags.len() {
        let tag = &tags[index];
        index += 1;
        if tag.closing || tag.name != name {
            continue;
        }
        let Some(close) = tags[index..]
            .iter()
            .position(|other| other.closing && other.name == name)
        else {
            continue;
        };
        found.push(Element {
            open: tag.clone(),
            inner: tags[index..index + close].to_vec(),
            range: tag.range.start..tags[index + close].range.end,
        });
        index += close + 1;
    }
    found
}

fn parse_tag(text: &str, start: usize, limit: usize) -> Option<Tag> {
    let bytes = text.as_bytes();
    let mut index = start + 1;
    let closing = bytes.get(index) == Some(&b'/');
    index += usize::from(closing);
    let name_start = index;
    if !bytes.get(index)?.is_ascii_alphabetic() {
        return None;
    }
    while index < limit
        && (bytes[index].is_ascii_alphanumeric() || matches!(bytes[index], b'-' | b'_'))
    {
        index += 1;
    }
    let name = text[name_start..index].to_ascii_lowercase();
    let name_end = index;
    let mut attributes = Vec::new();
    loop {
        while index < limit && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        match bytes.get(index).filter(|_| index < limit)? {
            b'>' => break,
            b'/' if bytes.get(index + 1) == Some(&b'>') => {
                index += 1;
                break;
            }
            _ => {}
        }
        // A malformed attribute still leaves a tag: callers that count tags
        // must fail closed, and callers that need attributes find none.
        let Some((attribute, next)) = parse_attribute(text, index, limit) else {
            return Some(Tag {
                name,
                range: start..name_end,
                closing,
                attributes,
            });
        };
        attributes.push(attribute);
        index = next;
    }
    Some(Tag {
        name,
        range: start..index + 1,
        closing,
        attributes,
    })
}

fn parse_attribute(text: &str, start: usize, limit: usize) -> Option<((String, String), usize)> {
    let bytes = text.as_bytes();
    let key_len = text[start..limit]
        .find(|ch: char| ch == '=' || ch == '>' || ch == '/' || ch.is_ascii_whitespace())?;
    if key_len == 0 {
        return None;
    }
    let key = text[start..start + key_len].to_ascii_lowercase();
    let index = start + key_len;
    if bytes.get(index) != Some(&b'=') {
        return Some(((key, String::new()), index));
    }
    let quote = *bytes.get(index + 1)?;
    if !matches!(quote, b'"' | b'\'') {
        let end = text[index + 1..limit].find(|ch: char| ch == '>' || ch.is_ascii_whitespace())?;
        return Some((
            (key, text[index + 1..index + 1 + end].to_owned()),
            index + 1 + end,
        ));
    }
    let value_start = index + 2;
    let value_len = text[value_start..limit].find([char::from(quote), '\n'])?;
    if bytes[value_start + value_len] == b'\n' {
        return None;
    }
    let value = text[value_start..value_start + value_len].to_owned();
    Some(((key, value), value_start + value_len + 1))
}

/// Decodes the five XML entities Feishu writes in attribute values and text.
pub(super) fn decode_entities(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

/// Escapes text for an XML attribute value or element.
pub(super) fn escape_xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::super::syntax::scan;
    use super::*;

    #[test]
    fn figures_expose_source_attributes_with_cjk_and_gt() {
        let text = "<table><tr><td><figure view-type=\"Preview\"><source name=\"演示 🙂 a>b.mp4\" mime='video/mp4' size=12 token=\"tok1\"/></figure></td></tr></table>\n";
        let all = tags(text, &scan(text));
        let figures = elements(&all, "figure");
        assert_eq!(figures.len(), 1);
        let source = &figures[0].inner[0];
        assert_eq!(source.name, "source");
        assert_eq!(source.get("name"), Some("演示 🙂 a>b.mp4"));
        assert_eq!(source.get("mime"), Some("video/mp4"));
        assert_eq!(source.get("size"), Some("12"));
        assert_eq!(source.get("token"), Some("tok1"));
        assert!(text[figures[0].range.clone()].ends_with("</figure>"));
    }

    #[test]
    fn comments_unclosed_and_malformed_tags_are_skipped() {
        let text = "<div><!-- <whiteboard/> --><figure><p>x</p></div>\n\n<sheet bad=\"open>\n\n\\<task/> `<okr/>` <https://a.b/c> <chat_card chat-id=\"c\"/>\n";
        let all = tags(text, &scan(text));
        let names: Vec<&str> = all.iter().map(|tag| tag.name.as_str()).collect();
        assert_eq!(
            names,
            ["div", "figure", "p", "p", "div", "sheet", "chat_card"]
        );
        assert!(
            all[5].attributes.is_empty(),
            "a broken attribute is dropped"
        );
        assert!(elements(&all, "figure").is_empty(), "no closing tag");
        assert_eq!(decode_entities("&lt;a&gt; &amp;amp;"), "<a> &amp;");
        assert_eq!(escape_xml("<\"&\">"), "&lt;&quot;&amp;&quot;&gt;");
    }
}
