//! The HTML fragment renderer beyond the CommonMark corpus: UTF-8, CRLF and
//! tab boundaries, extension blocks and robustness.

// Tests may unwrap and panic freely.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod inline_support;

use inline_support::html;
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
