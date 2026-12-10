//! Tests for glossary export (`Plain`, `Footnotes`, `Appendix`) across
//! Markdown, HTML, and PDF (Pandoc AST + Typst pipeline), covering both
//! `*[Term]: Definition` and inline `[[term:...]]` / `[[term:...|...]]` syntax.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use pica_buffer::Rope;
use pica_export::{
    AstOptions, ExportFormat, ExportTheme, GlossaryExportMode, export_html_with_glossary,
    export_markdown_with_glossary, prepare_export_with_glossary, to_pandoc,
    to_pandoc_with_glossary,
};
use pica_markdown::{
    DialectFlags, GlossaryEntry, GlossarySource, HtmlOptions, SyntaxTree, render_html,
};

const SAMPLE: &str = "\
# CST 标题不应包裹

正文说明 Pica 使用 CST 与 ==重点高亮==，但 `CST` 代码和 [CST](https://example.com) 链接不应被替换。

*[CST]: Concrete Syntax Tree（无损具体语法树）
";

const DAILY_BRIEF: &str = "\
# AI 行业日报

今日重点关注 [[term:KV Cache]]（也称 [[term:KV Cache|键值缓存]]）与 [[term:Speculative Decoding|投机解码]]，
同时在正文再次提到 KV Cache，而代码 `[[term:KV Cache]]` 与公式 $[[term:KV Cache]]$ 必须保持原样。

*[Speculative Decoding]: 使用小草稿模型并行验证以加速自回归生成。
";

fn sample_vault_entries() -> Vec<GlossaryEntry> {
    let mut kv = GlossaryEntry::simple(
        "KV Cache",
        "在自回归推理中缓存历史注意力键值对以加速解码。",
        GlossarySource::Workspace,
        None,
    );
    kv.aliases = vec!["键值缓存".to_owned()];

    let unused = GlossaryEntry::simple(
        "UnreferencedTerm",
        "This term is in the vault but never mentioned in the brief.",
        GlossarySource::Workspace,
        None,
    );
    vec![kv, unused]
}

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

#[test]
fn markdown_export_supports_plain_footnotes_and_appendix_modes() {
    let rope = Rope::from(DAILY_BRIEF);
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
    let vault = sample_vault_entries();

    // 1. Plain mode: strips `[[term:...]]` and `*[Term]:`, keeps code/math verbatim.
    let plain = export_markdown_with_glossary(&tree, &rope, &vault, GlossaryExportMode::Plain);
    assert!(plain.contains("今日重点关注 KV Cache（也称 键值缓存）与 投机解码"));
    assert!(plain.contains("`[[term:KV Cache]]`"));
    assert!(plain.contains("$[[term:KV Cache]]$"));
    assert!(!plain.contains("*[Speculative Decoding]:"));
    assert!(!plain.contains("[^g1]"));
    assert!(!plain.contains("## 本篇名词解释"));
    assert!(!plain.contains("UnreferencedTerm"));

    // 2. Footnotes mode: converts first occurrence of each referenced term into standard footnotes.
    let footnotes =
        export_markdown_with_glossary(&tree, &rope, &vault, GlossaryExportMode::Footnotes);
    assert!(
        footnotes.contains("KV Cache[^g1]（也称 键值缓存）与 投机解码[^g2]"),
        "unexpected footnotes body:\n{footnotes}"
    );
    assert!(
        footnotes.contains("[^g1]: **KV Cache** — 在自回归推理中缓存历史注意力键值对以加速解码。"),
        "missing g1 footnote:\n{footnotes}"
    );
    assert!(
        footnotes
            .contains("[^g2]: **Speculative Decoding** — 使用小草稿模型并行验证以加速自回归生成。"),
        "missing g2 footnote:\n{footnotes}"
    );
    assert!(!footnotes.contains("*[Speculative Decoding]:"));
    assert!(!footnotes.contains("UnreferencedTerm"));

    // 3. Appendix mode: clean prose + `## 本篇名词解释` listing only referenced terms.
    let appendix =
        export_markdown_with_glossary(&tree, &rope, &vault, GlossaryExportMode::Appendix);
    assert!(appendix.contains("今日重点关注 KV Cache（也称 键值缓存）与 投机解码"));
    assert!(
        appendix.contains("## 本篇名词解释"),
        "missing heading:\n{appendix}"
    );
    assert!(appendix.contains("- **KV Cache**：在自回归推理中缓存历史注意力键值对以加速解码。"));
    assert!(
        appendix.contains("- **Speculative Decoding**：使用小草稿模型并行验证以加速自回归生成。")
    );
    assert!(!appendix.contains("UnreferencedTerm"));
}

#[test]
fn html_export_supports_all_three_glossary_modes() {
    let rope = Rope::from(DAILY_BRIEF);
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
    let vault = sample_vault_entries();

    let plain_html = export_html_with_glossary(&tree, &rope, &vault, GlossaryExportMode::Plain);
    assert!(plain_html.contains("KV Cache（也称 键值缓存）与 投机解码"));
    assert!(plain_html.contains("<code>[[term:KV Cache]]</code>"));
    assert!(!plain_html.contains("class=\"footnotes\""));
    assert!(!plain_html.contains("本篇名词解释"));

    let fn_html = export_html_with_glossary(&tree, &rope, &vault, GlossaryExportMode::Footnotes);
    assert!(
        fn_html.contains("class=\"footnotes\"") && fn_html.contains("自回归推理中缓存历史注意力"),
        "HTML footnotes missing:\n{fn_html}"
    );
    assert!(!fn_html.contains("UnreferencedTerm"));

    let app_html = export_html_with_glossary(&tree, &rope, &vault, GlossaryExportMode::Appendix);
    assert!(
        app_html.contains("本篇名词解释") && app_html.contains("Speculative Decoding"),
        "HTML appendix missing:\n{app_html}"
    );
    assert!(!app_html.contains("UnreferencedTerm"));
}

#[test]
fn pdf_and_pandoc_ast_export_supports_all_three_glossary_modes() {
    let tmp = tempfile::tempdir().expect("tmp");
    let rope = Rope::from(DAILY_BRIEF);
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
    let vault = sample_vault_entries();

    // Plain mode -> clean prose, no Note, no pica-glossary div.
    let plain_ast = to_pandoc_with_glossary(
        &tree,
        &rope,
        &AstOptions {
            glossary_mode: GlossaryExportMode::Plain,
            ..AstOptions::default()
        },
        &vault,
    )
    .to_json();
    // Prose `[[term:...]]` is stripped, while code span and inline math keep literal text intact.
    assert!(!plain_ast.contains("[[term:Speculative"));
    assert!(!plain_ast.contains("|键值缓存]]"));
    assert!(plain_ast.contains("\"Code\"") && plain_ast.contains("[[term:KV Cache]]"));
    assert!(!plain_ast.contains("\"Note\""));
    assert!(!plain_ast.contains("\"pica-glossary\""));
    assert!(!plain_ast.contains("UnreferencedTerm"));

    // Footnotes mode -> emits Pandoc `Note` for referenced terms (HTML & PDF/Typst native footnotes).
    let fn_prepared = prepare_export_with_glossary(
        &tree,
        &rope,
        tmp.path(),
        ExportFormat::Pdf,
        ExportTheme::Light,
        &vault,
        GlossaryExportMode::Footnotes,
    )
    .expect("prepare pdf footnotes");
    let fn_json = fn_prepared.document().to_json();
    assert!(
        fn_json.contains("\"Note\""),
        "PDF AST missing footnotes: {fn_json}"
    );
    assert!(fn_json.contains("KV") && fn_json.contains("Speculative"));
    assert!(!fn_json.contains("\"pica-glossary\""));
    assert!(!fn_json.contains("UnreferencedTerm"));

    // Appendix mode -> emits `pica-glossary` DefinitionList with `本篇名词解释` heading for PDF/HTML.
    let app_prepared = prepare_export_with_glossary(
        &tree,
        &rope,
        tmp.path(),
        ExportFormat::Pdf,
        ExportTheme::Light,
        &vault,
        GlossaryExportMode::Appendix,
    )
    .expect("prepare pdf appendix");
    let app_json = app_prepared.document().to_json();
    assert!(app_json.contains("\"pica-glossary\"") && app_json.contains("本篇名词解释"));
    assert!(app_json.contains("\"DefinitionList\""));
    assert!(!app_json.contains("UnreferencedTerm"));
}
