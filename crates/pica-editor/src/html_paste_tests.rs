use pica_markdown::{DialectFlags, HtmlOptions, SyntaxTree, render_html};

use super::*;

fn render(markdown: &str) -> String {
    let tree = SyntaxTree::parse(markdown, DialectFlags::pica());
    render_html(&tree, markdown, HtmlOptions::default())
}

#[test]
fn cjk_emoji_tables_links_and_math_survive_an_html_round_trip() {
    let source = concat!(
        "## 标题 🙂\n\n",
        "一段 **粗体**、*强调*、`代码` 与 $x+y$。\n\n",
        "[链接](https://example.com/a%20b)\n\n",
        "| 名称 | 数量 |\n",
        "| :--- | ---: |\n",
        "| 茶 🍵 | **两杯** |\n\n",
        "$$\nx_1 + x_2\n$$\n",
    );
    let html = render(source);
    let markdown = html_to_markdown(&html).expect("Markdown");
    assert_eq!(render(&markdown), html, "{markdown}");
}

#[test]
fn lists_code_and_escapes_are_canonical_markdown() {
    let html = concat!(
        "<ul><li>一 🙂</li><li>two<ul><li>nested</li></ul></li></ul>",
        "<ol start='3'><li>third</li></ol>",
        "<pre><code class='language-rust'>fn main() {\n  println!(\"界\");\n}</code></pre>",
        "<p>a | b &lt;script&gt; [x]</p>",
    );
    let markdown = html_to_markdown(html).expect("Markdown");
    assert!(
        markdown.contains("- 一 🙂\n- two\n  - nested"),
        "{markdown}"
    );
    assert!(markdown.contains("3. third"), "{markdown}");
    assert!(markdown.contains("```rust\nfn main()"), "{markdown}");
    assert!(
        markdown.contains("a \\| b \\<script\\> \\[x\\]"),
        "{markdown}"
    );
}

#[test]
fn active_content_and_unsafe_urls_do_not_reach_markdown() {
    let markdown = html_to_markdown(concat!(
        "<script>alert(1)</script><style>body{}</style>",
        "<p onclick='alert(1)'>safe <a href='javascript:alert(1)'>label</a> ",
        "<img src='file:///etc/passwd' alt='secret'></p>",
    ))
    .expect("Markdown");
    assert_eq!(markdown, "safe label secret");
}

#[test]
fn excessive_input_nesting_and_output_are_rejected() {
    assert_eq!(
        html_to_markdown(&"x".repeat(MAX_HTML_BYTES + 1)),
        Err(HtmlPasteError::InputTooLarge)
    );
    let nested = format!(
        "{}{}",
        "<div>".repeat(MAX_DEPTH + 2),
        "</div>".repeat(MAX_DEPTH + 2)
    );
    assert_eq!(html_to_markdown(&nested), Err(HtmlPasteError::TooDeep));
    let extreme_nested = format!("{}{}", "<div>".repeat(15_000), "</div>".repeat(15_000));
    assert_eq!(
        html_to_markdown(&extreme_nested),
        Err(HtmlPasteError::TooDeep)
    );
    assert_eq!(
        limit_output("x".repeat(MAX_MARKDOWN_BYTES + 1)),
        Err(HtmlPasteError::OutputTooLarge)
    );
}
