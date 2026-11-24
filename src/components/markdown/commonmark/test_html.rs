//! Test-only CST to HTML serializer for CommonMark spec conformance.
//!
//! Pica's editor never uses this path; GPUI consumes the native adapter.

use std::collections::BTreeMap;

use serde::Deserialize;

use super::{CommonMarkDocument, CommonMarkLinkData, CommonMarkNode, CommonMarkNodeKind};

pub(super) fn render(source: &str, document: &CommonMarkDocument) -> String {
    render_children(source, &document.root.children)
}

fn render_children(source: &str, children: &[CommonMarkNode]) -> String {
    let mut html = String::new();
    for node in children {
        render_node(source, node, &mut html);
    }
    html
}

fn render_node(source: &str, node: &CommonMarkNode, html: &mut String) {
    match node.kind {
        CommonMarkNodeKind::Document
        | CommonMarkNodeKind::BlankLine
        | CommonMarkNodeKind::LinkReferenceDefinition { .. } => {
            html.push_str(&render_children(source, &node.children));
        }
        CommonMarkNodeKind::List {
            ordered,
            start,
            tight,
        } => {
            if ordered {
                if start == 1 {
                    html.push_str("<ol>\n");
                } else {
                    html.push_str(&format!("<ol start=\"{start}\">\n"));
                }
            } else {
                html.push_str("<ul>\n");
            }
            for item in &node.children {
                render_list_item(source, item, tight, html);
            }
            html.push_str(if ordered { "</ol>\n" } else { "</ul>\n" });
        }
        CommonMarkNodeKind::ListItem => render_list_item(source, node, false, html),
        CommonMarkNodeKind::BlockQuote => {
            html.push_str("<blockquote>\n");
            html.push_str(&render_children(source, &node.children));
            html.push_str("</blockquote>\n");
        }
        CommonMarkNodeKind::Paragraph => {
            html.push_str("<p>");
            html.push_str(&render_children(source, &node.children));
            html.push_str("</p>\n");
        }
        CommonMarkNodeKind::Heading { level } => {
            html.push_str(&format!("<h{level}>"));
            html.push_str(&render_children(source, &node.children));
            html.push_str(&format!("</h{level}>\n"));
        }
        CommonMarkNodeKind::ThematicBreak => html.push_str("<hr />\n"),
        CommonMarkNodeKind::HtmlBlock => {
            for child in &node.children {
                html.push_str(&source[child.span.range()]);
            }
        }
        CommonMarkNodeKind::FencedCodeBlock | CommonMarkNodeKind::IndentedCodeBlock => {
            html.push_str("<pre><code");
            if let Some(info) = node.info {
                let decoded =
                    super::decode_backslash_escapes_and_entities(&source[info.start..info.end]);
                if let Some(language) = decoded.split_whitespace().next() {
                    html.push_str(" class=\"language-");
                    escape_attribute(language, html);
                    html.push('"');
                }
            }
            html.push('>');
            let mut content = String::new();
            for child in &node.children {
                render_node(source, child, &mut content);
            }
            // CommonMark code blocks include a final line feed even when the
            // source's last content line reaches EOF without a terminator.
            if !content.is_empty() && !content.ends_with('\n') {
                content.push('\n');
            }
            html.push_str(&content);
            html.push_str("</code></pre>\n");
        }
        CommonMarkNodeKind::Text => escape_text(&source[node.span.start..node.span.end], html),
        CommonMarkNodeKind::VirtualSpaces(count) => {
            html.extend(std::iter::repeat_n(' ', count));
        }
        CommonMarkNodeKind::Entity(ref decoded) => escape_text(decoded, html),
        CommonMarkNodeKind::SoftBreak => html.push('\n'),
        CommonMarkNodeKind::HardBreak => html.push_str("<br />\n"),
        CommonMarkNodeKind::Link(data) => {
            html.push_str("<a");
            render_destination(source, data, "href", html);
            render_title(source, data, html);
            html.push('>');
            html.push_str(&render_children(source, &node.children));
            html.push_str("</a>");
        }
        CommonMarkNodeKind::Image(data) => {
            html.push_str("<img");
            render_destination(source, data, "src", html);
            html.push_str(" alt=\"");
            escape_attribute(&plain_inline_text(source, &node.children), html);
            html.push('"');
            render_title(source, data, html);
            html.push_str(" />");
        }
        CommonMarkNodeKind::Autolink => {
            let destination = node
                .info
                .map(|span| &source[span.start..span.end])
                .unwrap_or_default();
            let href = if destination.contains(':') {
                percent_encode_uri(destination)
            } else {
                format!("mailto:{}", percent_encode_uri(destination))
            };
            html.push_str("<a href=\"");
            escape_attribute(&href, html);
            html.push_str("\">");
            html.push_str(&render_children(source, &node.children));
            html.push_str("</a>");
        }
        CommonMarkNodeKind::RawHtml => {
            html.push_str(&source[node.span.start..node.span.end]);
        }
        CommonMarkNodeKind::CodeSpan => {
            html.push_str("<code>");
            let raw = node
                .children
                .iter()
                .map(|child| &source[child.span.start..child.span.end])
                .collect::<String>();
            let content = normalize_code_span(&raw);
            escape_text(&content, html);
            html.push_str("</code>");
        }
        CommonMarkNodeKind::Emphasis => {
            html.push_str("<em>");
            html.push_str(&render_children(source, &node.children));
            html.push_str("</em>");
        }
        CommonMarkNodeKind::Strong => {
            html.push_str("<strong>");
            html.push_str(&render_children(source, &node.children));
            html.push_str("</strong>");
        }
    }
}

fn render_destination(source: &str, data: CommonMarkLinkData, attribute: &str, html: &mut String) {
    let destination = super::decode_backslash_escapes_and_entities(
        &source[data.destination.start..data.destination.end],
    );
    let destination = percent_encode_uri(&destination);
    html.push_str(&format!(" {attribute}=\""));
    escape_attribute(&destination, html);
    html.push('"');
}

fn render_title(source: &str, data: CommonMarkLinkData, html: &mut String) {
    if let Some(title) = data.title {
        let title = super::decode_backslash_escapes_and_entities(&source[title.start..title.end]);
        html.push_str(" title=\"");
        escape_attribute(&title, html);
        html.push('"');
    }
}

fn plain_inline_text(source: &str, children: &[CommonMarkNode]) -> String {
    let mut text = String::new();
    for child in children {
        match &child.kind {
            CommonMarkNodeKind::Text | CommonMarkNodeKind::RawHtml => {
                text.push_str(&source[child.span.start..child.span.end]);
            }
            CommonMarkNodeKind::Entity(decoded) => text.push_str(decoded),
            CommonMarkNodeKind::SoftBreak | CommonMarkNodeKind::HardBreak => text.push('\n'),
            CommonMarkNodeKind::CodeSpan => {
                let raw = child
                    .children
                    .iter()
                    .map(|content| &source[content.span.start..content.span.end])
                    .collect::<String>();
                text.push_str(&normalize_code_span(&raw));
            }
            _ => text.push_str(&plain_inline_text(source, &child.children)),
        }
    }
    text
}

fn percent_encode_uri(text: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut encoded = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte <= 0x20
            || byte >= 0x7f
            || matches!(byte, b'"' | b'<' | b'>' | b'[' | b']' | b'\\' | b'`')
        {
            encoded.push('%');
            encoded.push(HEX[(byte >> 4) as usize] as char);
            encoded.push(HEX[(byte & 0x0f) as usize] as char);
        } else {
            encoded.push(byte as char);
        }
    }
    encoded
}

fn normalize_code_span(raw: &str) -> String {
    let mut normalized = raw.replace("\r\n", " ").replace(['\r', '\n'], " ");
    if normalized.len() >= 2
        && normalized.starts_with(' ')
        && normalized.ends_with(' ')
        && normalized.chars().any(|ch| ch != ' ')
    {
        normalized.remove(0);
        normalized.pop();
    }
    normalized
}

fn render_list_item(source: &str, node: &CommonMarkNode, tight: bool, html: &mut String) {
    let children: Vec<_> = node
        .children
        .iter()
        .filter(|child| child.kind != CommonMarkNodeKind::BlankLine)
        .collect();
    if children.is_empty() {
        html.push_str("<li></li>\n");
        return;
    }
    html.push_str("<li>");
    let starts_with_inline = tight && children[0].kind == CommonMarkNodeKind::Paragraph;
    if !starts_with_inline {
        html.push('\n');
    }
    for (index, child) in children.iter().enumerate() {
        if tight && child.kind == CommonMarkNodeKind::Paragraph {
            html.push_str(&render_children(source, &child.children));
            if index + 1 < children.len() {
                html.push('\n');
            }
        } else {
            render_node(source, child, html);
        }
    }
    html.push_str("</li>\n");
}

fn escape_text(text: &str, output: &mut String) {
    for ch in text.chars() {
        match ch {
            '&' => output.push_str("&amp;"),
            '<' => output.push_str("&lt;"),
            '>' => output.push_str("&gt;"),
            '"' => output.push_str("&quot;"),
            _ => output.push(ch),
        }
    }
}

fn escape_attribute(text: &str, output: &mut String) {
    for ch in text.chars() {
        match ch {
            '&' => output.push_str("&amp;"),
            '<' => output.push_str("&lt;"),
            '>' => output.push_str("&gt;"),
            '"' => output.push_str("&quot;"),
            _ => output.push(ch),
        }
    }
}

#[derive(Deserialize)]
struct SpecExample {
    example: usize,
    section: String,
    markdown: String,
    html: String,
}

#[test]
fn diagnostic_html_renderer_covers_current_native_blocks() {
    let source = "# Head\n\npara & text\n\n```rust\n<x>\n```\n";
    let document = super::CommonMarkParser::parse(source);
    assert_eq!(
        render(source, &document),
        "<h1>Head</h1>\n<p>para &amp; text</p>\n<pre><code class=\"language-rust\">&lt;x&gt;\n</code></pre>\n"
    );
}

#[test]
fn diagnostic_html_renderer_outputs_nested_and_lazy_blockquotes() {
    let source = "> outer\ncontinued\n> > inner\n";
    let document = super::CommonMarkParser::parse(source);
    assert_eq!(
        render(source, &document),
        "<blockquote>\n<p>outer\ncontinued</p>\n<blockquote>\n<p>inner</p>\n</blockquote>\n</blockquote>\n"
    );
}

#[test]
fn code_blocks_include_a_final_line_feed_at_eof() {
    for source in ["    foo", "```\nfoo"] {
        let document = super::CommonMarkParser::parse(source);
        assert_eq!(
            render(source, &document),
            "<pre><code>foo\n</code></pre>\n",
            "source: {source:?}"
        );
    }
}

#[test]
fn list_code_blank_lines_discard_container_indentation() {
    let source = "- a\n- ```\n  b\n  \n  \n  ```\n- c\n";
    let document = super::CommonMarkParser::parse(source);
    assert_eq!(
        render(source, &document),
        "<ul>\n<li>a</li>\n<li>\n<pre><code>b\n\n\n</code></pre>\n</li>\n<li>c</li>\n</ul>\n"
    );
}

#[test]
fn commonmark_0_31_2_html_conformance() {
    let examples: Vec<SpecExample> = serde_json::from_str(include_str!(
        "../../../../tests/fixtures/commonmark-0.31.2/spec.json"
    ))
    .expect("CommonMark spec JSON should be valid");
    let mut passed = 0;
    let failure_section = std::env::var("COMMONMARK_FAILURE_SECTION").ok();
    let mut sections = BTreeMap::<String, (usize, usize)>::new();
    let mut failures = Vec::new();
    for example in examples {
        let document = super::CommonMarkParser::parse(&example.markdown);
        let actual = render(&example.markdown, &document);
        let section = sections.entry(example.section.clone()).or_default();
        section.1 += 1;
        if actual == example.html {
            passed += 1;
            section.0 += 1;
        } else if failures.len() < 12
            || failure_section.as_deref() == Some(example.section.as_str())
        {
            failures.push(format!(
                "example {} ({})\nexpected: {:?}\nactual:   {:?}",
                example.example, example.section, example.html, actual
            ));
        }
    }
    for (section, (passed, total)) in &sections {
        eprintln!("{section}: {passed}/{total}");
    }
    assert!(
        failures.is_empty() && passed == 652,
        "CommonMark passed {passed}/652\n{}",
        failures.join("\n\n")
    );
}
