//! Tests for graceful export degradation of `*[Term]: Definition` glossary blocks
//! across `pica-markdown::render_html` and `pica-export::to_pandoc`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use pica_buffer::Rope;
use pica_export::{AstOptions, to_pandoc};
use pica_markdown::{DialectFlags, HtmlOptions, SyntaxTree, render_html};

const SAMPLE: &str = "\
# CST 标题不应包裹

正文说明 Pica 使用 CST 与 ==重点高亮==，但 `CST` 代码和 [CST](https://example.com) 链接不应被替换。

*[CST]: Concrete Syntax Tree（无损具体语法树）
";

#[test]
fn html_renderer_emits_abbr_and_omits_raw_glossary_block() {
    let rope = Rope::from(SAMPLE);
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
    let html = render_html(&tree, &rope, HtmlOptions::default());

    assert!(
        html.contains(
            "<abbr class=\"pica-term\" title=\"Concrete Syntax Tree（无损具体语法树）\">CST</abbr>"
        ),
        "prose CST should become <abbr class=\"pica-term\">: {html}"
    );
    assert!(
        html.contains("<code>CST</code>"),
        "inline code CST must stay untouched: {html}"
    );
    assert!(
        html.contains("<a href=\"https://example.com\">CST</a>"),
        "link text CST must not nest <abbr>: {html}"
    );
    assert!(
        html.contains("<mark>重点高亮</mark>"),
        "highlight syntax must emit <mark>: {html}"
    );
    assert!(
        !html.contains("*[CST]:"),
        "raw glossary definition paragraph must be omitted from rendered HTML: {html}"
    );
}

#[test]
fn pandoc_ast_wraps_terms_in_pica_term_span_and_appends_glossary_appendix() {
    let rope = Rope::from(SAMPLE);
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
    let doc = to_pandoc(&tree, &rope, &AstOptions::default());
    let json = doc.to_json();

    assert!(
        json.contains("\"pica-term\"") && json.contains("Concrete Syntax Tree（无损具体语法树）"),
        "Pandoc AST must wrap matched prose term in .pica-term Span with title/data-definition: {json}"
    );
    assert!(
        json.contains("\"DefinitionList\"") && json.contains("\"pica-glossary\""),
        "Pandoc AST must append self-contained Glossary DefinitionList for PDF/DOCX/Typst: {json}"
    );
    assert!(
        json.contains("\"mark\""),
        "Pandoc AST must represent ==highlight== as .mark Span: {json}"
    );
    assert!(
        !json.contains("*[CST]:"),
        "raw glossary definition paragraph must be omitted from body blocks: {json}"
    );
}
