//! Integration tests verifying readable export degradation of user-defined
//! custom inline and block syntax rules across Markdown, HTML, and PDF exports.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_buffer::{Revision, Rope};
use pica_export::{
    AstOptions, ExportFormat, ExportTheme, MarkdownBundleRequest, export_markdown_bundle,
    prepare_export_with_custom_syntax, to_pandoc_with_custom_syntax,
};
use pica_markdown::{
    BlockExportStrategy, CustomBlockRule, CustomInlineRule, CustomSyntaxRuleSet, DialectFlags,
    ExportDegradeTarget, InlineExportStrategy, SyntaxTree,
};

fn sample_rules() -> CustomSyntaxRuleSet {
    CustomSyntaxRuleSet {
        inline: vec![
            CustomInlineRule {
                id: "focus".to_owned(),
                name: "重点".to_owned(),
                start: Some("@@".to_owned()),
                end: Some("@@".to_owned()),
                pattern: None,
                icon_prefix: Some("★ ".to_owned()),
                export: InlineExportStrategy::Bold,
                ..CustomInlineRule::default()
            },
            CustomInlineRule {
                id: "ticket".to_owned(),
                name: "工单".to_owned(),
                start: None,
                end: None,
                pattern: Some(r"#[A-Z]+-[0-9]+".to_owned()),
                icon_prefix: None,
                export: InlineExportStrategy::Code,
                ..CustomInlineRule::default()
            },
        ],
        block: vec![
            CustomBlockRule::preset_fold(),
            CustomBlockRule::preset_card(),
            CustomBlockRule::preset_columns(),
            CustomBlockRule {
                id: "quote-box".to_owned(),
                name: "引用框".to_owned(),
                fence_type: "tipbox".to_owned(),
                export: BlockExportStrategy::Blockquote,
                ..CustomBlockRule::preset_card()
            },
        ],
    }
}

const SAMPLE_DOC: &str = r#"# 自定义语法导出测试

正文包含 @@关键结论@@ 和 #PICA-423，但代码 `@@保留原样@@` 与公式 $@@math@@ + 1$ 必须保持原样。

```rust
let literal = "@@code_block@@";
```

:::fold 展开详情
折叠区块里包含 @@子重点@@ 与普通说明。
:::

:::card 架构卡片
核心架构说明段落。
:::

:::columns 双栏对照
左栏内容
---
右栏内容
:::

:::tipbox 提示
请保持零重叠。
:::
"#;

#[test]
fn markdown_bundle_export_degrades_custom_syntax_without_raw_delimiters() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let out_dir = root.join("out-md");
    let rope = Rope::from(SAMPLE_DOC);
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
    let rules = sample_rules();

    let report = export_markdown_bundle(&MarkdownBundleRequest {
        tree: &tree,
        source: &rope,
        revision: Revision::new(1),
        document_dir: root,
        resource_root: root,
        output_dir: &out_dir,
        file_name: "article.md",
        assets_dir: "assets",
        split_by_kind: false,
        media_base_url: None,
        public_url_profile: None,
        custom_syntax: Some(&rules),
    })
    .expect("export markdown bundle");
    assert!(report.bytes > 0);

    let exported = std::fs::read_to_string(out_dir.join("article.md")).unwrap();
    assert!(exported.contains("**★ 关键结论**"), "{exported}");
    assert!(exported.contains("`#PICA-423`"), "{exported}");
    assert!(exported.contains("`@@保留原样@@`"), "{exported}");
    assert!(exported.contains("$@@math@@ + 1$"), "{exported}");
    assert!(
        exported.contains("let literal = \"@@code_block@@\";"),
        "{exported}"
    );
    assert!(exported.contains("> **展开详情**"), "{exported}");
    assert!(exported.contains("**★ 子重点**"), "{exported}");
    assert!(exported.contains("#### 架构卡片"), "{exported}");
    assert!(exported.contains("左栏内容"), "{exported}");
    assert!(exported.contains("右栏内容"), "{exported}");
    assert!(!exported.contains(":::fold"), "{exported}");
    assert!(!exported.contains(":::card"), "{exported}");
    assert!(!exported.contains(":::columns"), "{exported}");
    assert!(!exported.contains(":::tipbox"), "{exported}");
    assert!(!exported.contains("<details>"), "{exported}");
}

#[test]
fn html_and_pdf_pandoc_ast_degrade_custom_syntax_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let rope = Rope::from(SAMPLE_DOC);
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
    let rules = sample_rules();

    // HTML export: HtmlDetails block emits semantic <details>/<summary>, inline becomes Strong/Code.
    let html_prepared = prepare_export_with_custom_syntax(
        &tree,
        &rope,
        dir.path(),
        ExportFormat::Html,
        ExportTheme::Light,
        &rules,
    )
    .expect("prepare html");
    let html_json = html_prepared.document().to_json();
    assert!(html_json.contains("<details>"), "{html_json}");
    assert!(
        html_json.contains("<summary>展开详情</summary>"),
        "{html_json}"
    );
    assert!(html_json.contains("\"Strong\""), "{html_json}");
    assert!(html_json.contains("关键结论"), "{html_json}");
    assert!(html_json.contains("架构卡片"), "{html_json}");
    assert!(!html_json.contains(":::fold"), "{html_json}");
    assert!(!html_json.contains(":::card"), "{html_json}");
    assert!(!html_json.contains(":::columns"), "{html_json}");

    // PDF export: zero raw <details> HTML tags and zero raw ::: / @@ syntax garbage.
    let pdf_prepared = prepare_export_with_custom_syntax(
        &tree,
        &rope,
        dir.path(),
        ExportFormat::Pdf,
        ExportTheme::Light,
        &rules,
    )
    .expect("prepare pdf");
    let pdf_json = pdf_prepared.document().to_json();
    assert!(!pdf_json.contains("<details>"), "{pdf_json}");
    assert!(!pdf_json.contains(":::fold"), "{pdf_json}");
    assert!(!pdf_json.contains(":::card"), "{pdf_json}");
    assert!(!pdf_json.contains("@@关键结论@@"), "{pdf_json}");
    assert!(pdf_json.contains("\"BlockQuote\""), "{pdf_json}");
    assert!(pdf_json.contains("展开详情"), "{pdf_json}");
    assert!(pdf_json.contains("关键结论"), "{pdf_json}");
    // Protected inline code & code block preserved verbatim.
    assert!(pdf_json.contains("@@保留原样@@"), "{pdf_json}");
    assert!(pdf_json.contains("@@code_block@@"), "{pdf_json}");

    // Direct AST helper parity check for Markdown target.
    let md_ast = to_pandoc_with_custom_syntax(
        &tree,
        &rope,
        &AstOptions::default(),
        &rules,
        ExportDegradeTarget::Markdown,
    )
    .to_json();
    assert!(!md_ast.contains(":::fold"), "{md_ast}");
    assert!(md_ast.contains("关键结论"), "{md_ast}");
}
