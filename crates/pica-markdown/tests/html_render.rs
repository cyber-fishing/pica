//! The HTML fragment renderer beyond the CommonMark corpus: UTF-8, CRLF and
//! tab boundaries, extension blocks and robustness.

// Tests may unwrap and panic freely.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod inline_support;

use std::time::{Duration, Instant};

use inline_support::html;
use pica_buffer::Rope;
use pica_markdown::{DialectFlags, HtmlOptions, SyntaxTree, render_html};

fn pica(text: &str) -> String {
    html(text, DialectFlags::pica())
}

#[test]
fn indented_code_strips_exactly_the_container_and_block_indent() {
    // Partially consumed tabs (CommonMark example 5) with CJK and CRLF.
    assert_eq!(
        pica("- a\r\n\r\n\t\t中文\r\n"),
        "<ul>\n<li>\n<p>a</p>\n<pre><code>  中文\n</code></pre>\n</li>\n</ul>\n"
    );
    assert_eq!(
        pica(">\t\t🙂\n"),
        "<blockquote>\n<pre><code>  🙂\n</code></pre>\n</blockquote>\n"
    );
    // Interior blank lines keep their extra spaces, trailing ones vanish.
    assert_eq!(
        pica("    a\n      \n    b\n\n"),
        "<pre><code>a\n  \nb\n</code></pre>\n"
    );
    // Container prefixes between lines are not part of the code.
    assert_eq!(
        pica("> - x\n>\n>       y\n>       z\n"),
        "<blockquote>\n<ul>\n<li>\n<p>x</p>\n<pre><code>y\nz\n</code></pre>\n</li>\n</ul>\n</blockquote>\n"
    );
}

#[test]
fn fenced_code_strips_the_fence_indent_and_skips_prefixes() {
    assert_eq!(
        pica("  ```\n   a\n    中\n  ```\n"),
        "<pre><code> a\n  中\n</code></pre>\n"
    );
    assert_eq!(
        pica("> ```rust extra\n> let x = 1;\n> ```\n"),
        "<blockquote>\n<pre><code class=\"language-rust\">let x = 1;\n</code></pre>\n</blockquote>\n"
    );
    assert_eq!(
        pica("```\r\nx\r\ny\r\n```\r\n"),
        "<pre><code>x\ny\n</code></pre>\n"
    );
    // Unclosed fences run to the end of the document.
    assert_eq!(pica("```\nx\n"), "<pre><code>x\n</code></pre>\n");
    assert_eq!(pica("```\n"), "<pre><code></code></pre>\n");
}

#[test]
fn tables_pad_truncate_and_align() {
    let table = pica("| a | b | c |\n|:--|:-:|--:|\n| 1 |\n| 1 | 2 | 3 | 4 |\n");
    assert_eq!(
        table,
        "<table>\n<thead>\n<tr>\n<th align=\"left\">a</th>\n<th align=\"center\">b</th>\n\
         <th align=\"right\">c</th>\n</tr>\n</thead>\n<tbody>\n<tr>\n<td align=\"left\">1</td>\n\
         <td align=\"center\"></td>\n<td align=\"right\"></td>\n</tr>\n<tr>\n\
         <td align=\"left\">1</td>\n<td align=\"center\">2</td>\n<td align=\"right\">3</td>\n\
         </tr>\n</tbody>\n</table>\n"
    );
    assert_eq!(
        pica("| 中 | 🙂 |\n|---|---|\n"),
        "<table>\n<thead>\n<tr>\n<th>中</th>\n<th>🙂</th>\n</tr>\n</thead>\n</table>\n"
    );
}

#[test]
fn urls_are_percent_encoded_and_attributes_escaped() {
    assert_eq!(
        pica("[x](/路径?q=\"1\"&r=2 \"t<>\")\n"),
        "<p><a href=\"/%E8%B7%AF%E5%BE%84?q=%221%22&amp;r=2\" title=\"t&lt;&gt;\">x</a></p>\n"
    );
    assert_eq!(
        pica("![🙂 *x* `c`](/a.png)\n"),
        "<p><img src=\"/a.png\" alt=\"🙂 x c\" /></p>\n"
    );
    assert_eq!(
        pica("[a]\n\n[a]: </my url> \"ti\\\"tle\"\n"),
        "<p><a href=\"/my%20url\" title=\"ti&quot;tle\">a</a></p>\n"
    );
}

#[test]
fn footnotes_nested_and_unreferenced() {
    let rendered =
        pica("a[^b] c[^b]\n\n> [^b]: quoted *note*\n>\n>     second\n\n[^b]: ignored duplicate\n");
    assert!(
        rendered
            .contains("<sup class=\"footnote-ref\"><a href=\"#fn-1\" id=\"fnref-1\">1</a></sup>")
    );
    assert!(rendered.contains("id=\"fnref-1-2\""));
    assert!(
        rendered.contains(
            "<li id=\"fn-1\">\n<p>quoted <em>note</em></p>\n<p>second <a href=\"#fnref-1\""
        )
    );
    assert!(!rendered.contains("ignored duplicate"));
}

#[test]
fn escape_mode_never_emits_raw_tags() {
    let text = "<script>alert(1)</script>\n\n<img src=x onerror=y> and <!-- c -->\n";
    let tree = SyntaxTree::parse(text, DialectFlags::pica());
    let rendered = render_html(&tree, text, HtmlOptions::default());
    assert!(!rendered.contains("<script>") && !rendered.contains("<img"));
    assert!(rendered.contains("&lt;script&gt;"));
}

#[test]
fn an_empty_document_renders_nothing() {
    assert_eq!(pica(""), "");
    assert_eq!(pica("\n\n"), "");
    assert_eq!(pica("---\na: b\n---\n"), "");
}

#[test]
fn deeply_nested_blocks_render_without_overflowing() {
    let quotes = format!("{}x\n", "> ".repeat(500));
    let lists: String = (0..300)
        .map(|i| format!("{}- x\n", "  ".repeat(i)))
        .collect();
    for text in [quotes, lists] {
        let rendered = pica(&text);
        assert!(rendered.contains('x'));
    }
}

#[test]
fn code_blocks_end_with_a_newline_without_one_in_the_source() {
    assert_eq!(pica("    x"), "<pre><code>x\n</code></pre>\n");
    assert_eq!(pica("```\nx"), "<pre><code>x\n</code></pre>\n");
    assert_eq!(
        pica("> ```\n> x"),
        "<blockquote>\n<pre><code>x\n</code></pre>\n</blockquote>\n"
    );
    assert_eq!(
        pica("- ```\n  x"),
        "<ul>\n<li>\n<pre><code>x\n</code></pre>\n</li>\n</ul>\n"
    );
    assert_eq!(pica("```\n```"), "<pre><code></code></pre>\n");
    assert_eq!(
        pica("```\n\u{4e2d}\r\n\u{6587}"),
        "<pre><code>\u{4e2d}\n\u{6587}\n</code></pre>\n"
    );
}

/// Renders `items` repetitions of a fenced code block in a list item from a
/// rope; returns the time it took and the output.
fn render_rope(items: usize) -> (Duration, String) {
    let text = "- ```\n  x\n  ```\n".repeat(items);
    let rope = Rope::from(text.as_str());
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
    let started = Instant::now();
    let rendered = render_html(&tree, &rope, HtmlOptions::default());
    let elapsed = started.elapsed();
    let plain = SyntaxTree::parse(text.as_str(), DialectFlags::pica());
    assert_eq!(
        rendered,
        render_html(&plain, text.as_str(), HtmlOptions::default())
    );
    (elapsed, rendered)
}

#[test]
fn rendering_a_rope_is_linear_in_the_document_size() {
    // One list of 512 KB: every item asks for the column of its line.
    let (small, _) = render_rope(8 * 1024);
    let (large, rendered) = render_rope(32 * 1024);
    assert_eq!(rendered.matches("<pre>").count(), 32 * 1024);
    // Four times the text may cost about four times as much; copying the
    // whole block for every item would cost sixteen times.
    assert!(
        large < small * 8 + Duration::from_millis(100),
        "{small:?} for 128 KB but {large:?} for 512 KB"
    );
    assert!(large < Duration::from_secs(10), "{large:?}");
}

/// Asserts that every footnote link has a target, every target is unique and
/// every definition of `text` is rendered, and returns the HTML.
fn assert_footnotes_resolve(text: &str, expected: usize) -> String {
    let rendered = pica(text);
    let ids: Vec<&str> = rendered.split("<li id=\"").skip(1).collect();
    assert_eq!(ids.len(), expected, "{rendered}");
    let ids: Vec<&str> = ids
        .iter()
        .map(|rest| rest.split('"').next().unwrap())
        .collect();
    for (index, id) in ids.iter().enumerate() {
        assert!(!ids[..index].contains(id), "duplicate {id} in {rendered}");
    }
    for part in rendered.split("href=\"#fn-").skip(1) {
        let number = part.split('"').next().unwrap();
        assert!(
            ids.contains(&format!("fn-{number}").as_str()),
            "no target for fn-{number} in {rendered}"
        );
    }
    rendered
}

#[test]
fn nested_footnote_definitions_are_rendered_once() {
    let rendered = assert_footnotes_resolve("a [^a]\n\n[^a]: x [^b]\n\n    [^b]: inner\n", 2);
    assert!(rendered.contains("inner"));
    assert_footnotes_resolve(
        "a [^a]\n\n[^a]: x [^b]\n\n    [^b]: y [^c]\n\n        [^c]: z\n",
        3,
    );
    assert_footnotes_resolve("[^a]: [^b]\n\n    [^b]: [^a]\n\nt [^a]\n", 2);
    assert_footnotes_resolve("t [^b] [^a]\n\n[^a]: x\n\n[^b]: y [^a]\n", 2);
}
