//! Block-level mapping of the Pandoc AST export.

// Tests may unwrap and panic freely.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use pica_export::{AstOptions, MermaidPolicy, RawHtmlPolicy};
use serde_json::json;
use support::{
    attr0, blocks, code_block, convert, convert_options, convert_with, para, plain, s, soft, sp,
    word_para,
};

#[test]
fn document_envelope_has_api_version_and_empty_meta() {
    let doc = convert("hi\n");
    assert_eq!(doc["pandoc-api-version"], json!([1, 23, 1]));
    assert_eq!(doc["meta"], json!({}));
    assert_eq!(doc["blocks"], json!([word_para("hi")]));
}

#[test]
fn headings_carry_slugs_only_at_top_level() {
    let got = blocks("# Hello, 世界 🙂\n\nSetext\n===\n\n> ## Quoted\n\n## Hello, 世界 🙂\n");
    assert_eq!(
        got,
        json!([
            {"t": "Header", "c": [1, ["hello-世界", [], []], [s("Hello,"), sp(), s("世界"), sp(), s("🙂")]]},
            {"t": "Header", "c": [1, ["setext", [], []], [s("Setext")]]},
            {"t": "BlockQuote", "c": [
                {"t": "Header", "c": [2, ["", [], []], [s("Quoted")]]}
            ]},
            {"t": "Header", "c": [2, ["hello-世界-1", [], []], [s("Hello,"), sp(), s("世界"), sp(), s("🙂")]]},
        ])
    );
}

#[test]
fn paragraph_with_soft_break_and_crlf() {
    let expected = json!([para(vec![s("one"), sp(), s("two"), soft(), s("three")])]);
    for source in ["one two\r\nthree\r\n", "one two \r\nthree\r\n"] {
        assert_eq!(blocks(source), expected, "{source:?}");
    }
}

#[test]
fn block_quote_and_thematic_break() {
    assert_eq!(
        blocks("> quote\n\n---\n"),
        json!([
            {"t": "BlockQuote", "c": [word_para("quote")]},
            {"t": "HorizontalRule"},
        ])
    );
}

#[test]
fn math_block_is_a_display_math_paragraph() {
    assert_eq!(
        blocks("$$\nx^2 + 中\n$$\n"),
        json!([para(vec![
            json!({"t": "Math", "c": [{"t": "DisplayMath"}, "x^2 + 中"]})
        ])])
    );
}

#[test]
fn bullet_list_tight_uses_plain_and_loose_uses_para() {
    assert_eq!(
        blocks("- a\n- b\n"),
        json!([{"t": "BulletList", "c": [[plain(vec![s("a")])], [plain(vec![s("b")])]]}])
    );
    assert_eq!(
        blocks("- a\n\n- b\n"),
        json!([{"t": "BulletList", "c": [[word_para("a")], [word_para("b")]]}])
    );
}

#[test]
fn nested_lists_are_tight_or_loose_independently() {
    let got = blocks("- a\n  - x\n  - y\n- b\n");
    assert_eq!(
        got,
        json!([{"t": "BulletList", "c": [
            [plain(vec![s("a")]), {"t": "BulletList", "c": [[plain(vec![s("x")])], [plain(vec![s("y")])]]}],
            [plain(vec![s("b")])],
        ]}])
    );
    let got = blocks("- a\n\n  - x\n  - y\n- b\n");
    assert_eq!(
        got,
        json!([{"t": "BulletList", "c": [
            [word_para("a"), {"t": "BulletList", "c": [[plain(vec![s("x")])], [plain(vec![s("y")])]]}],
            [word_para("b")],
        ]}])
    );
}

#[test]
fn ordered_lists_keep_start_and_delimiter() {
    assert_eq!(
        blocks("3. a\n4. b\n"),
        json!([{"t": "OrderedList", "c": [
            [3, {"t": "Decimal"}, {"t": "Period"}],
            [[plain(vec![s("a")])], [plain(vec![s("b")])]],
        ]}])
    );
    assert_eq!(
        blocks("1) a\n"),
        json!([{"t": "OrderedList", "c": [
            [1, {"t": "Decimal"}, {"t": "OneParen"}],
            [[plain(vec![s("a")])]],
        ]}])
    );
}

#[test]
fn task_items_start_with_a_ballot_box() {
    assert_eq!(
        blocks("- [x] done 中\n- [ ] todo\n"),
        json!([{"t": "BulletList", "c": [
            [plain(vec![s("☒"), sp(), s("done"), sp(), s("中")])],
            [plain(vec![s("☐"), sp(), s("todo")])],
        ]}])
    );
}

#[test]
fn fenced_code_uses_first_info_word_as_class() {
    assert_eq!(
        blocks("```rust ignore\nfn main() {}\n```\n"),
        json!([code_block(&["rust"], "fn main() {}")])
    );
    assert_eq!(
        blocks("```\nplain\n```\n"),
        json!([code_block(&[], "plain")])
    );
    assert_eq!(
        blocks("```mermaid\ngraph TD;\n```\n"),
        json!([code_block(&["mermaid"], "graph TD;")])
    );
}

#[test]
fn mermaid_asset_projection_is_explicit_and_ordered() {
    let source = "```MERMAID\ngraph TD; A-->B\n```\n\n```merm&#97;id extra\nsequenceDiagram\n A->>B: 你好 🙂\n```\n";
    for (policy, extension) in [(MermaidPolicy::Svg, "svg"), (MermaidPolicy::Png, "png")] {
        let doc = convert_options(
            source,
            AstOptions {
                mermaid: policy,
                ..AstOptions::default()
            },
        );
        let text = doc.to_string();
        assert!(!text.contains("CodeBlock"), "{text}");
        assert!(
            text.contains(&format!(".pica-generated/mermaid-0.{extension}")),
            "{text}"
        );
        assert!(
            text.contains(&format!(".pica-generated/mermaid-1.{extension}")),
            "{text}"
        );
    }
}

#[test]
fn fenced_code_keeps_cjk_emoji_and_crlf_bodies_exact() {
    assert_eq!(
        blocks("```\r\n中文 🙂\r\n  indented\r\n```\r\n"),
        json!([code_block(&[], "中文 🙂\n  indented")])
    );
}

#[test]
fn indented_code_block() {
    assert_eq!(
        blocks("    a\n      b\n"),
        json!([{"t": "CodeBlock", "c": [attr0(), "a\n  b"]}])
    );
}

#[test]
fn code_blocks_inside_quotes_and_list_items_have_exact_bodies() {
    assert_eq!(
        blocks("> ```\n> x\n>   y\n> ```\n"),
        json!([{"t": "BlockQuote", "c": [code_block(&[], "x\n  y")]}])
    );
    assert_eq!(
        blocks("- item\n\n  ```py\n  a\n    b\n  ```\n"),
        json!([{"t": "BulletList", "c": [[word_para("item"), code_block(&["py"], "a\n  b")]]}])
    );
    assert_eq!(
        blocks("- item\n\n      indented 中\n      more\n"),
        json!([{"t": "BulletList", "c": [[
            word_para("item"),
            {"t": "CodeBlock", "c": [attr0(), "indented 中\nmore"]}
        ]]}])
    );
    assert_eq!(
        blocks(">     quoted code\n>     second\n"),
        json!([{"t": "BlockQuote", "c": [{"t": "CodeBlock", "c": [attr0(), "quoted code\nsecond"]}]}])
    );
}

fn cell(text: &str) -> serde_json::Value {
    json!([attr0(), {"t": "AlignDefault"}, 1, 1, [plain(vec![s(text)])]])
}

#[test]
fn table_has_alignments_and_rows_are_padded_or_truncated() {
    let got = blocks("| a | b | c |\n|:--|:-:|--:|\n| 1 |\n| 1 | 2 | 3 | 4 |\n");
    let aligned =
        |align: &str, text: &str| json!([attr0(), {"t": align}, 1, 1, [plain(vec![s(text)])]]);
    let empty = |align: &str| json!([attr0(), {"t": align}, 1, 1, []]);
    assert_eq!(
        got,
        json!([{"t": "Table", "c": [
            attr0(),
            [null, []],
            [
                [{"t": "AlignLeft"}, {"t": "ColWidthDefault"}],
                [{"t": "AlignCenter"}, {"t": "ColWidthDefault"}],
                [{"t": "AlignRight"}, {"t": "ColWidthDefault"}],
            ],
            [attr0(), [[attr0(), [
                aligned("AlignLeft", "a"), aligned("AlignCenter", "b"), aligned("AlignRight", "c")
            ]]]],
            [[attr0(), 0, [], [
                [attr0(), [aligned("AlignLeft", "1"), empty("AlignCenter"), empty("AlignRight")]],
                [attr0(), [aligned("AlignLeft", "1"), aligned("AlignCenter", "2"), aligned("AlignRight", "3")]],
            ]]],
            [attr0(), []],
        ]}])
    );
}

#[test]
fn table_cells_hold_inlines_including_escaped_pipes_in_code() {
    let got = blocks("| 中 |\n|---|\n| `a\\|b` |\n");
    let body_cell = &got[0]["c"][4][0][3][0][1][0];
    assert_eq!(
        body_cell,
        &json!([attr0(), {"t": "AlignDefault"}, 1, 1, [plain(vec![json!({"t": "Code", "c": [attr0(), "a|b"]})])]])
    );
    assert_eq!(got[0]["c"][3][1][0][1][0], cell("中"));
}

#[test]
fn callout_with_title() {
    assert_eq!(
        blocks("> [!WARNING] Be *careful*\n> body\n"),
        json!([{"t": "Div", "c": [
            ["", ["callout", "callout-warning"], []],
            [
                {"t": "Div", "c": [["", ["callout-title"], []], [para(vec![s("Be"), sp(), json!({"t": "Emph", "c": [s("careful")]})])]]},
                word_para("body"),
            ]
        ]}])
    );
}

#[test]
fn callout_without_title_uses_capitalised_type() {
    assert_eq!(
        blocks("> [!note]\n> body 中\n"),
        json!([{"t": "Div", "c": [
            ["", ["callout", "callout-note"], []],
            [
                {"t": "Div", "c": [["", ["callout-title"], []], [para(vec![s("Note")])]]},
                para(vec![s("body"), sp(), s("中")]),
            ]
        ]}])
    );
}

#[test]
fn link_definitions_and_footnote_definitions_make_no_blocks() {
    assert_eq!(blocks("[a]: /x\n\n[^n]: note\n"), json!([]));
}

#[test]
fn html_blocks_follow_the_policy() {
    let source = "<div onclick=\"evil()\">hi</div>\n\n<script>alert(1)</script>\n";
    let sanitized = convert_with(source, RawHtmlPolicy::Sanitize).to_string();
    assert!(sanitized.contains("RawBlock"));
    assert!(!sanitized.contains("<script"));
    assert!(!sanitized.contains("onclick"));
    assert_eq!(
        convert_with(source, RawHtmlPolicy::Drop)["blocks"],
        json!([])
    );
}

#[test]
fn safe_html_block_passes_through_sanitize() {
    assert_eq!(
        convert_with("<div>hi</div>\n", RawHtmlPolicy::Sanitize)["blocks"],
        json!([{"t": "RawBlock", "c": ["html", "<div>hi</div>"]}])
    );
}

#[test]
fn pathological_nesting_does_not_overflow_the_stack() {
    let quotes = format!("{}deep\n", "> ".repeat(2000));
    let doc = convert(&quotes);
    assert!(doc["blocks"].is_array());
    let lists: String = (0..500)
        .map(|i| format!("{}- x\n", "  ".repeat(i % 200)))
        .collect();
    assert!(convert(&lists)["blocks"].is_array());
    let emphasis = format!("{}x{}\n", "*a ".repeat(3000), " b*".repeat(3000));
    assert!(convert(&emphasis)["blocks"].is_array());
    let links = format!("{}x{}\n", "[".repeat(5000), "](u)".repeat(5000));
    assert!(convert(&links)["blocks"].is_array());
}
