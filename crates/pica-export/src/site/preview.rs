//! What a card shows of a page — a plain-text excerpt and the first image —
//! read from the page's own Pandoc AST after its links and resources were
//! rewritten. Nothing here looks at Markdown.

use serde_json::Value;

use super::summary::{Paper, is_asset_path};

/// The longest excerpt, in characters.
const EXCERPT_CHARS: usize = 180;

/// The card paper of a page whose finished AST is `document`, written at the
/// site-relative `output`.
pub(super) fn paper_of(document: &Value, title: &str, output: &str) -> Paper {
    let blocks = document.get("blocks").and_then(Value::as_array);
    let blocks = blocks.map(Vec::as_slice).unwrap_or_default();
    Paper {
        title: title.to_owned(),
        excerpt: excerpt(blocks),
        image: first_image(blocks).and_then(|url| site_relative(output, &url)),
    }
}

/// The first paragraph as plain text, shortened at a character boundary.
fn excerpt(blocks: &[Value]) -> String {
    let Some(inlines) = blocks.iter().find_map(paragraph_inlines) else {
        return String::new();
    };
    let mut text = String::new();
    flatten(inlines, &mut text);
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= EXCERPT_CHARS {
        return text;
    }
    let mut short: String = text.chars().take(EXCERPT_CHARS).collect();
    short.push('…');
    short
}

/// The inlines of a paragraph with some words in it. Headings, lists, code
/// and quotes are skipped: a card wants prose.
fn paragraph_inlines(block: &Value) -> Option<&[Value]> {
    let tag = block.get("t")?.as_str()?;
    if tag != "Para" && tag != "Plain" {
        return None;
    }
    let inlines = block.get("c")?.as_array()?;
    let mut text = String::new();
    flatten(inlines, &mut text);
    (!text.trim().is_empty()).then_some(inlines.as_slice())
}

/// Appends the visible text of `inlines`; notes, images and raw markup add
/// nothing.
fn flatten(inlines: &[Value], out: &mut String) {
    for inline in inlines {
        let content = inline.get("c");
        match inline.get("t").and_then(Value::as_str) {
            Some("Str") => out.push_str(content.and_then(Value::as_str).unwrap_or_default()),
            Some("Space" | "SoftBreak" | "LineBreak") => out.push(' '),
            Some("Code" | "Math") => {
                let text = content.and_then(|c| c.get(1)).and_then(Value::as_str);
                out.push_str(text.unwrap_or_default());
            }
            Some(
                "Emph" | "Strong" | "Strikeout" | "Superscript" | "Subscript" | "SmallCaps"
                | "Underline",
            ) => {
                flatten(as_inlines(content), out);
            }
            Some("Quoted" | "Span" | "Link" | "Cite") => {
                flatten(as_inlines(content.and_then(|c| c.get(1))), out);
            }
            _ => {}
        }
    }
}

fn as_inlines(value: Option<&Value>) -> &[Value] {
    value
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

/// The URL of the first image anywhere in `blocks`, in document order.
fn first_image(blocks: &[Value]) -> Option<String> {
    fn walk(value: &Value) -> Option<String> {
        match value {
            Value::Object(map) => {
                if map.get("t").and_then(Value::as_str) == Some("Image") {
                    let url = map.get("c").and_then(|c| c.pointer("/2/0"));
                    return url.and_then(Value::as_str).map(str::to_owned);
                }
                map.get("c").and_then(walk)
            }
            Value::Array(items) => items.iter().find_map(walk),
            _ => None,
        }
    }
    blocks.iter().find_map(walk)
}

/// The site-relative path of `url` as written in the page at `output`, when
/// it is a staged asset of the site (relative, below `assets/`).
fn site_relative(output: &str, url: &str) -> Option<String> {
    let url = url.split(['?', '#']).next().unwrap_or_default();
    if url.is_empty() || url.contains(':') || url.starts_with('/') {
        return None;
    }
    let decoded = percent_decode(url)?;
    let mut parts: Vec<&str> = output.split('/').collect();
    parts.pop();
    for part in decoded.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            name => parts.push(name),
        }
    }
    let path = parts.join("/");
    is_asset_path(&path).then_some(path)
}

/// `%XX` escapes decoded; `None` for a malformed escape or invalid UTF-8.
fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = text.get(index + 1..index + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::node;

    fn doc(blocks: Vec<Value>) -> Value {
        node::document(serde_json::Map::new(), blocks)
    }

    fn words(text: &str) -> Vec<Value> {
        let mut inlines = Vec::new();
        for (index, word) in text.split(' ').enumerate() {
            if index > 0 {
                inlines.push(node::space());
            }
            inlines.push(node::str_(word));
        }
        inlines
    }

    #[test]
    fn the_excerpt_is_the_first_paragraph_with_words() {
        let document = doc(vec![
            node::header(1, node::null_attr(), words("标题")),
            node::para(vec![node::image(
                node::null_attr(),
                Vec::new(),
                "assets/a.png",
                "",
            )]),
            node::para(vec![
                node::strong(words("重要")),
                node::space(),
                node::str_("内容🙂"),
                node::note(vec![node::para(words("脚注不要"))]),
                node::space(),
                node::link(node::null_attr(), words("链接 文字"), "x.html", ""),
            ]),
            node::para(words("第二段")),
        ]);
        let paper = paper_of(&document, "标题", "笔记/页.html");
        assert_eq!(paper.excerpt, "重要 内容🙂 链接 文字");
    }

    #[test]
    fn a_long_excerpt_is_cut_at_a_character_boundary() {
        let document = doc(vec![node::para(words(&"长句子 ".repeat(100)))]);
        let paper = paper_of(&document, "t", "a.html");
        assert_eq!(paper.excerpt.chars().count(), EXCERPT_CHARS + 1);
        assert!(paper.excerpt.ends_with('…'));
    }

    #[test]
    fn the_first_staged_image_becomes_site_relative() {
        let image = node::image(
            node::null_attr(),
            Vec::new(),
            "../../assets/pica-%E5%9B%BE.png",
            "",
        );
        let document = doc(vec![node::para(vec![image])]);
        let paper = paper_of(&document, "t", "一/二/页.html");
        assert_eq!(paper.image.as_deref(), Some("assets/pica-图.png"));
    }

    #[test]
    fn remote_escaping_or_unstaged_images_are_not_used() {
        for url in [
            "https://example.org/a.png",
            "../../etc/x.png",
            "/assets/a.png",
            "img/a.png",
            "%zz",
        ] {
            let image = node::image(node::null_attr(), Vec::new(), url, "");
            let document = doc(vec![node::para(vec![image])]);
            assert_eq!(paper_of(&document, "t", "a/b.html").image, None, "{url}");
        }
    }

    #[test]
    fn a_page_without_prose_or_images_has_an_empty_paper() {
        let document = doc(vec![node::code_block(node::null_attr(), "fn main() {}")]);
        let paper = paper_of(&document, "代码 page", "a.html");
        assert_eq!(paper.excerpt, "");
        assert_eq!(paper.image, None);
        assert_eq!(paper.title, "代码 page");
    }
}
