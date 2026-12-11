//! Block presentation: leaf kinds, containers and block-level syntax.

// Tests assert with unwrap and expect on purpose; a failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod presentation_common;

use presentation_common::{check, check_with_reveal};

#[test]
fn heading_levels_and_closing_hashes() {
    check(
        "# One\n\n###### Six ##\n\n## Two ## \n\n### 标题😀 ###",
        &[
            "- | Heading1 | _:\"One\"",
            "- | Blank",
            "- | Heading6 | _:\"Six\"",
            "- | Blank",
            "- | Heading2 | _:\"Two\" SYNTAX:\" \"",
            "- | Blank",
            "- | Heading3 | _:\"标题😀\"",
        ],
        &[
            "- | Heading1 | SYNTAX:\"# \" _:\"One\"",
            "- | Blank",
            "- | Heading6 | SYNTAX:\"###### \" _:\"Six\" SYNTAX:\" ##\"",
            "- | Blank",
            "- | Heading2 | SYNTAX:\"## \" _:\"Two\" SYNTAX:\" ## \"",
            "- | Blank",
            "- | Heading3 | SYNTAX:\"### \" _:\"标题😀\" SYNTAX:\" ###\"",
        ],
    );
}

#[test]
fn setext_headings() {
    check_with_reveal(
        "Setext **b**\n===",
        2..2,
        &["- | Heading1 | _:\"Setext \" STRONG:\"b\""],
        &[
            "- | Heading1 | _:\"Setext \" STRONG|SYNTAX:\"**\" STRONG:\"b\" STRONG|SYNTAX:\"**\" _:\"\\n\" SYNTAX:\"===\"",
        ],
        &["- | Heading1 | _:\"Setext \" STRONG:\"b\" _:\"\\n\" SYNTAX:\"===\""],
    );
}

#[test]
fn setext_level_two() {
    check_with_reveal(
        "Sub\n---",
        1..1,
        &["- | Heading2 | _:\"Sub\""],
        &["- | Heading2 | _:\"Sub\" _:\"\\n\" SYNTAX:\"---\""],
        &["- | Heading2 | _:\"Sub\" _:\"\\n\" SYNTAX:\"---\""],
    );
}

#[test]
fn paragraphs_and_blank_lines() {
    check(
        "a\n\n\nb",
        &[
            "- | Paragraph | _:\"a\"",
            "- | Blank | _:\"\\n\"",
            "- | Paragraph | _:\"b\"",
        ],
        &[
            "- | Paragraph | _:\"a\"",
            "- | Blank | _:\"\\n\"",
            "- | Paragraph | _:\"b\"",
        ],
    );
}

#[test]
fn fenced_code_with_language() {
    check(
        "```rust ignore\nlet x = 1;\n```",
        &["- | Code(rust) | CODE:\"let x = 1;\""],
        &[
            "- | Code(rust) | CODE|SYNTAX:\"```\" CODE|SYNTAX:\"rust ignore\" CODE:\"\\n\" CODE:\"let x = 1;\" CODE:\"\\n\" CODE|SYNTAX:\"```\"",
        ],
    );
}

#[test]
fn fenced_code_without_language_and_unclosed() {
    check(
        "~~~\nx",
        &["- | Code | CODE:\"x\""],
        &["- | Code | CODE|SYNTAX:\"~~~\" CODE:\"\\n\" CODE:\"x\""],
    );
}

#[test]
fn indented_code() {
    check_with_reveal(
        "    indented\n    more",
        6..6,
        &["- | Code | CODE:\"indented\" CODE:\"\\n\" CODE:\"more\""],
        &["- | Code | CODE:\"    indented\" CODE:\"\\n\" CODE:\"    more\""],
        &["- | Code | CODE:\"    indented\" CODE:\"\\n\" CODE:\"    more\""],
    );
}

#[test]
fn math_block() {
    check(
        "$$\nx^2\n$$",
        &[
            "- | MathBlock | MATH|SYNTAX:\"$$\" MATH:\"\\n\" MATH:\"x^2\" MATH:\"\\n\" MATH|SYNTAX:\"$$\"",
        ],
        &[
            "- | MathBlock | MATH|SYNTAX:\"$$\" MATH:\"\\n\" MATH:\"x^2\" MATH:\"\\n\" MATH|SYNTAX:\"$$\"",
        ],
    );
}

#[test]
fn thematic_break() {
    check_with_reveal(
        "***",
        0..3,
        &["- | ThematicBreak"],
        &["- | ThematicBreak | SYNTAX:\"***\""],
        &["- | ThematicBreak | SYNTAX:\"***\""],
    );
}

#[test]
fn html_block() {
    check(
        "<div>\nhi\n</div>",
        &["- | HtmlBlock | HTML:\"<div>\" HTML:\"\\n\" HTML:\"hi\" HTML:\"\\n\" HTML:\"</div>\""],
        &["- | HtmlBlock | HTML:\"<div>\" HTML:\"\\n\" HTML:\"hi\" HTML:\"\\n\" HTML:\"</div>\""],
    );
}

#[test]
fn table_keeps_every_delimiter_but_styles_the_inline_markup() {
    check(
        "| a | b |\n|---|---|\n| **1** | 2 |",
        &[
            "- | Table | _:\"|\" _:\" a \" _:\"|\" _:\" b \" _:\"|\" _:\"\\n\" _:\"|\" _:\"---\" _:\"|\" _:\"---\" _:\"|\" _:\"\\n\" _:\"|\" _:\" \" STRONG|SYNTAX:\"**\" STRONG:\"1\" STRONG|SYNTAX:\"**\" _:\" \" _:\"|\" _:\" 2 \" _:\"|\"",
        ],
        &[
            "- | Table | _:\"|\" _:\" a \" _:\"|\" _:\" b \" _:\"|\" _:\"\\n\" _:\"|\" _:\"---\" _:\"|\" _:\"---\" _:\"|\" _:\"\\n\" _:\"|\" _:\" \" STRONG|SYNTAX:\"**\" STRONG:\"1\" STRONG|SYNTAX:\"**\" _:\" \" _:\"|\" _:\" 2 \" _:\"|\"",
        ],
    );
}

#[test]
fn frontmatter() {
    check(
        "---\ntitle: x\n---\n\nbody",
        &[
            "- | Frontmatter | SYNTAX:\"---\" _:\"\\n\" _:\"title: x\" _:\"\\n\" SYNTAX:\"---\"",
            "- | Blank",
            "- | Paragraph | _:\"body\"",
        ],
        &[
            "- | Frontmatter | SYNTAX:\"---\" _:\"\\n\" _:\"title: x\" _:\"\\n\" SYNTAX:\"---\"",
            "- | Blank",
            "- | Paragraph | _:\"body\"",
        ],
    );
}

#[test]
fn link_reference_definition() {
    check_with_reveal(
        "[a]: /u \"t\"",
        3..3,
        &["- | Definition"],
        &["- | Definition | _:\"[a]: \" _:\"/u\" _:\" \" _:\"\\\"t\\\"\""],
        &["- | Definition | _:\"[a]: \" _:\"/u\" _:\" \" _:\"\\\"t\\\"\""],
    );
}

#[test]
fn nested_quotes() {
    check(
        "> quote\n> more\n\n> > nested",
        &[
            "Q | Paragraph | _:\"quote\" _:\"\\n\" _:\"more\"",
            "- | Blank",
            "Q Q | Paragraph | _:\"nested\"",
        ],
        &[
            "Q | Paragraph | SYNTAX:\"> \" _:\"quote\" _:\"\\n\" SYNTAX:\"> \" _:\"more\"",
            "- | Blank",
            "Q Q | Paragraph | SYNTAX:\"> > \" _:\"nested\"",
        ],
    );
}

#[test]
fn quote_with_list() {
    check(
        "> - item\n> - item2",
        &[
            "Q L:b^ | Paragraph | _:\"item\"",
            "Q L:b^ | Paragraph | _:\"item2\"",
        ],
        &[
            "Q L:b^ | Paragraph | SYNTAX:\"> - \" _:\"item\"",
            "Q L:b^ | Paragraph | SYNTAX:\"> - \" _:\"item2\"",
        ],
    );
}

#[test]
fn nested_lists() {
    check(
        "- a\n  - b\n    1. c",
        &[
            "L:b^ | Paragraph | _:\"a\"",
            "L:b L:b^ | Paragraph | _:\"b\"",
            "L:b L:b L:o1^ | Paragraph | _:\"c\"",
        ],
        &[
            "L:b^ | Paragraph | SYNTAX:\"- \" _:\"a\"",
            "L:b L:b^ | Paragraph | SYNTAX:\"  - \" _:\"b\"",
            "L:b L:b L:o1^ | Paragraph | SYNTAX:\"    1. \" _:\"c\"",
        ],
    );
}

#[test]
fn ordered_from_five_with_paren() {
    check(
        "5) five\n6) six\n   cont",
        &[
            "L:o5^ | Paragraph | _:\"five\"",
            "L:o6^ | Paragraph | _:\"six\" _:\"\\n\" _:\"cont\"",
        ],
        &[
            "L:o5^ | Paragraph | SYNTAX:\"5) \" _:\"five\"",
            "L:o6^ | Paragraph | SYNTAX:\"6) \" _:\"six\" _:\"\\n\" SYNTAX:\"   \" _:\"cont\"",
        ],
    );
}

#[test]
fn ordered_from_three_with_dot() {
    check(
        "3. a\n4. b\n5. c",
        &[
            "L:o3^ | Paragraph | _:\"a\"",
            "L:o4^ | Paragraph | _:\"b\"",
            "L:o5^ | Paragraph | _:\"c\"",
        ],
        &[
            "L:o3^ | Paragraph | SYNTAX:\"3. \" _:\"a\"",
            "L:o4^ | Paragraph | SYNTAX:\"4. \" _:\"b\"",
            "L:o5^ | Paragraph | SYNTAX:\"5. \" _:\"c\"",
        ],
    );
}

#[test]
fn task_items() {
    check(
        "- [ ] open\n- [x] done",
        &[
            "L:t-@2^ | Paragraph | _:\"open\"",
            "L:t+@13^ | Paragraph | _:\"done\"",
        ],
        &[
            "L:t-@2^ | Paragraph | SYNTAX:\"- [ ] \" _:\"open\"",
            "L:t+@13^ | Paragraph | SYNTAX:\"- [x] \" _:\"done\"",
        ],
    );
}

#[test]
fn task_item_in_ordered_list() {
    check(
        "2. [X] done",
        &["L:t+@3^ | Paragraph | _:\"done\""],
        &["L:t+@3^ | Paragraph | SYNTAX:\"2. [X] \" _:\"done\""],
    );
}

#[test]
fn callouts() {
    check(
        "> [!NOTE] **Title**\n> body\n> second\n\n> [!Tip]",
        &[
            "C:note | CalloutTitle | STRONG:\"Title\"",
            "C:note | Paragraph | _:\"body\" _:\"\\n\" _:\"second\"",
            "- | Blank",
            "C:tip | CalloutTitle",
        ],
        &[
            "C:note | CalloutTitle | SYNTAX:\"> [!NOTE]\" _:\" \" STRONG|SYNTAX:\"**\" STRONG:\"Title\" STRONG|SYNTAX:\"**\"",
            "C:note | Paragraph | SYNTAX:\"> \" _:\"body\" _:\"\\n\" SYNTAX:\"> \" _:\"second\"",
            "- | Blank",
            "C:tip | CalloutTitle | SYNTAX:\"> [!Tip]\"",
        ],
    );
}

#[test]
fn callout_empty_titles_fold_signs_and_nested_quotes() {
    check(
        "> [!NOTE]",
        &["C:note | CalloutTitle"],
        &["C:note | CalloutTitle | SYNTAX:\"> [!NOTE]\""],
    );
    check(
        "> [!TiP]+",
        &["C:tip | CalloutTitle"],
        &["C:tip | CalloutTitle | SYNTAX:\"> [!TiP]+\""],
    );
    check(
        "> [!DANGER]- 自定义",
        &["C:danger | CalloutTitle | _:\"自定义\""],
        &["C:danger | CalloutTitle | SYNTAX:\"> [!DANGER]-\" _:\" 自定义\""],
    );
    check(
        "> > [!WARNING] 标题\n> > 正文",
        &[
            "Q C:warning | CalloutTitle | _:\"标题\"",
            "Q C:warning | Paragraph | _:\"正文\"",
        ],
        &[
            "Q C:warning | CalloutTitle | SYNTAX:\"> > [!WARNING]\" _:\" 标题\"",
            "Q C:warning | Paragraph | SYNTAX:\"> > \" _:\"正文\"",
        ],
    );
}

#[test]
fn callout_blank_lines_and_multiple_paragraphs_keep_their_container() {
    check(
        "> [!NOTE]\n> first\n>\n> second",
        &[
            "C:note | CalloutTitle",
            "C:note | Paragraph | _:\"first\"",
            "C:note | ContainerLine",
            "C:note | Paragraph | _:\"second\"",
        ],
        &[
            "C:note | CalloutTitle | SYNTAX:\"> [!NOTE]\"",
            "C:note | Paragraph | SYNTAX:\"> \" _:\"first\"",
            "C:note | ContainerLine | SYNTAX:\">\"",
            "C:note | Paragraph | SYNTAX:\"> \" _:\"second\"",
        ],
    );
}

#[test]
fn callout_in_list() {
    check(
        "- > [!warning] careful\n  > text",
        &[
            "L:b^ C:warning | CalloutTitle | _:\"careful\"",
            "L:b C:warning | Paragraph | _:\"text\"",
        ],
        &[
            "L:b^ C:warning | CalloutTitle | SYNTAX:\"- > [!warning]\" _:\" careful\"",
            "L:b C:warning | Paragraph | SYNTAX:\"  > \" _:\"text\"",
        ],
    );
}

#[test]
fn footnote_definition_with_two_leaves() {
    check_with_reveal(
        "[^1]: foot\n\n    more",
        7..7,
        &[
            "F:1^ | Paragraph | _:\"foot\"",
            "F:1 | Blank",
            "F:1 | Paragraph | _:\"more\"",
        ],
        &[
            "F:1^ | Paragraph | SYNTAX:\"[^1]: \" _:\"foot\"",
            "F:1 | Blank",
            "F:1 | Paragraph | SYNTAX:\"    \" _:\"more\"",
        ],
        &[
            "F:1^ | Paragraph | SYNTAX:\"[^1]: \" _:\"foot\"",
            "F:1 | Blank",
            "F:1 | Paragraph | _:\"more\"",
        ],
    );
}

#[test]
fn loose_items_first_only_on_first_leaf() {
    check(
        "- a\n\n  b\n- c",
        &[
            "L:b^ | Paragraph | _:\"a\"",
            "L:b | Blank",
            "L:b | Paragraph | _:\"b\"",
            "L:b^ | Paragraph | _:\"c\"",
        ],
        &[
            "L:b^ | Paragraph | SYNTAX:\"- \" _:\"a\"",
            "L:b | Blank",
            "L:b | Paragraph | SYNTAX:\"  \" _:\"b\"",
            "L:b^ | Paragraph | SYNTAX:\"- \" _:\"c\"",
        ],
    );
}

#[test]
fn empty_items_get_a_container_line() {
    check(
        "-\n- x",
        &["L:b^ | ContainerLine", "L:b^ | Paragraph | _:\"x\""],
        &[
            "L:b^ | ContainerLine | SYNTAX:\"-\"",
            "L:b^ | Paragraph | SYNTAX:\"- \" _:\"x\"",
        ],
    );
}

#[test]
fn code_in_quote() {
    check(
        "> ```rust\n> code\n> ```",
        &["Q | Code(rust) | CODE:\"code\""],
        &[
            "Q | Code(rust) | SYNTAX:\"> \" CODE|SYNTAX:\"```\" CODE|SYNTAX:\"rust\" CODE:\"\\n\" CODE|SYNTAX:\"> \" CODE:\"code\" CODE:\"\\n\" CODE|SYNTAX:\"> \" CODE|SYNTAX:\"```\"",
        ],
    );
}

#[test]
fn code_in_list_item() {
    check(
        "- ```\n  x\n  ```\n\n      ind",
        &[
            "L:b^ | Code | CODE:\"x\"",
            "L:b | Blank",
            "L:b | Code | CODE:\"ind\"",
        ],
        &[
            "L:b^ | Code | SYNTAX:\"- \" CODE|SYNTAX:\"```\" CODE:\"\\n\" CODE|SYNTAX:\"  \" CODE:\"x\" CODE:\"\\n\" CODE|SYNTAX:\"  \" CODE|SYNTAX:\"```\"",
            "L:b | Blank",
            "L:b | Code | CODE|SYNTAX:\"  \" CODE:\"    ind\"",
        ],
    );
}

#[test]
fn cjw_emoji_crlf_containers() {
    check(
        "- [x] 中\r\n  **b**\r\n\r\n> q😀\r\n> r\r",
        &[
            "L:t+@2^ | Paragraph | _:\"中\" _:\"\\r\\n\" STRONG:\"b\"",
            "L:t+@2 | Blank",
            "Q | Paragraph | _:\"q😀\" _:\"\\r\\n\" _:\"r\"",
        ],
        &[
            "L:t+@2^ | Paragraph | SYNTAX:\"- [x] \" _:\"中\" _:\"\\r\\n\" SYNTAX:\"  \" STRONG|SYNTAX:\"**\" STRONG:\"b\" STRONG|SYNTAX:\"**\"",
            "L:t+@2 | Blank",
            "Q | Paragraph | SYNTAX:\"> \" _:\"q😀\" _:\"\\r\\n\" SYNTAX:\"> \" _:\"r\"",
        ],
    );
}

#[test]
fn cjk_headings_and_code_in_quote() {
    check(
        "> # 标题😀\n> ```\n> 代码😀\n> ```\n",
        &["Q | Heading1 | _:\"标题😀\"", "Q | Code | CODE:\"代码😀\""],
        &[
            "Q | Heading1 | SYNTAX:\"> # \" _:\"标题😀\"",
            "Q | Code | CODE|SYNTAX:\"> \" CODE|SYNTAX:\"```\" CODE:\"\\n\" CODE|SYNTAX:\"> \" CODE:\"代码😀\" CODE:\"\\n\" CODE|SYNTAX:\"> \" CODE|SYNTAX:\"```\"",
        ],
    );
}

#[test]
fn markers_task_item() {
    check(
        "- [x] task",
        &["L:t+@2^ | Paragraph | _:\"task\""],
        &["L:t+@2^ | Paragraph | SYNTAX:\"- [x] \" _:\"task\""],
    );
}

#[test]
fn markers_ordered_ten_paren() {
    check(
        "10) item",
        &["L:o10^ | Paragraph | _:\"item\""],
        &["L:o10^ | Paragraph | SYNTAX:\"10) \" _:\"item\""],
    );
}

#[test]
fn markers_nested_quote_list() {
    check(
        "> - nested\n>   more",
        &["Q L:b^ | Paragraph | _:\"nested\" _:\"\\n\" _:\"more\""],
        &["Q L:b^ | Paragraph | SYNTAX:\"> - \" _:\"nested\" _:\"\\n\" SYNTAX:\">   \" _:\"more\""],
    );
}

#[test]
fn markers_footnote_definition() {
    check_with_reveal(
        "[^n]: note",
        7..7,
        &["F:n^ | Paragraph | _:\"note\""],
        &["F:n^ | Paragraph | SYNTAX:\"[^n]: \" _:\"note\""],
        &["F:n^ | Paragraph | SYNTAX:\"[^n]: \" _:\"note\""],
    );
}

#[test]
fn markers_callout() {
    check(
        "> [!NOTE] t\n> body",
        &[
            "C:note | CalloutTitle | _:\"t\"",
            "C:note | Paragraph | _:\"body\"",
        ],
        &[
            "C:note | CalloutTitle | SYNTAX:\"> [!NOTE]\" _:\" t\"",
            "C:note | Paragraph | SYNTAX:\"> \" _:\"body\"",
        ],
    );
}

#[test]
fn markers_loose_item_two_paragraphs() {
    check(
        "- a\n\n  b\n",
        &[
            "L:b^ | Paragraph | _:\"a\"",
            "L:b | Blank",
            "L:b | Paragraph | _:\"b\"",
        ],
        &[
            "L:b^ | Paragraph | SYNTAX:\"- \" _:\"a\"",
            "L:b | Blank",
            "L:b | Paragraph | SYNTAX:\"  \" _:\"b\"",
        ],
    );
}
