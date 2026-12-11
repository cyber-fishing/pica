//! Block presentation under `LiveWysiwyg` with the caret inside a node.

// Tests assert with unwrap and expect on purpose; a failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod presentation_common;

use presentation_common::check_with_reveal;

#[test]
fn callout_marker_reveals_without_losing_custom_inline_title() {
    check_with_reveal(
        "> [!WaRnInG]- 注意 $m$ 😀\r\n> 正文\r\n",
        14..14,
        &[
            "C:warning | CalloutTitle | _:\"注意 \" MATH|SYNTAX:\"$\" MATH:\"m\" MATH|SYNTAX:\"$\" _:\" 😀\"",
            "C:warning | Paragraph | _:\"正文\"",
        ],
        &[
            "C:warning | CalloutTitle | SYNTAX:\"> [!WaRnInG]-\" _:\" 注意 \" MATH|SYNTAX:\"$\" MATH:\"m\" MATH|SYNTAX:\"$\" _:\" 😀\"",
            "C:warning | Paragraph | SYNTAX:\"> \" _:\"正文\"",
        ],
        &[
            "C:warning | CalloutTitle | SYNTAX:\"[!WaRnInG]-\" _:\" 注意 \" MATH|SYNTAX:\"$\" MATH:\"m\" MATH|SYNTAX:\"$\" _:\" 😀\"",
            "C:warning | Paragraph | _:\"正文\"",
        ],
    );
}

#[test]
fn heading_marker_revealed() {
    check_with_reveal(
        "# Title *x*",
        3..3,
        &["- | Heading1 | _:\"Title \" EMPHASIS:\"x\""],
        &[
            "- | Heading1 | SYNTAX:\"# \" _:\"Title \" EMPHASIS|SYNTAX:\"*\" EMPHASIS:\"x\" EMPHASIS|SYNTAX:\"*\"",
        ],
        &["- | Heading1 | SYNTAX:\"# \" _:\"Title \" EMPHASIS:\"x\""],
    );
}

#[test]
fn emphasis_delimiters_revealed_with_caret_inside() {
    check_with_reveal(
        "a **b _c_ d** e",
        4..4,
        &["- | Paragraph | _:\"a \" STRONG:\"b \" STRONG|EMPHASIS:\"c\" STRONG:\" d\" _:\" e\""],
        &[
            "- | Paragraph | _:\"a \" STRONG|SYNTAX:\"**\" STRONG:\"b \" STRONG|EMPHASIS|SYNTAX:\"_\" STRONG|EMPHASIS:\"c\" STRONG|EMPHASIS|SYNTAX:\"_\" STRONG:\" d\" STRONG|SYNTAX:\"**\" _:\" e\"",
        ],
        &[
            "- | Paragraph | _:\"a \" STRONG|SYNTAX:\"**\" STRONG:\"b \" STRONG|EMPHASIS:\"c\" STRONG:\" d\" STRONG|SYNTAX:\"**\" _:\" e\"",
        ],
    );
}

#[test]
fn only_the_touched_node_reveals() {
    check_with_reveal(
        "[l](/u) [m](/v)",
        3..3,
        &["- | Paragraph | LINK:\"l\"->/u _:\" \" LINK:\"m\"->/v"],
        &[
            "- | Paragraph | LINK|SYNTAX:\"[\"->/u LINK:\"l\"->/u LINK|SYNTAX:\"](\"->/u LINK|SYNTAX:\"/u\"->/u LINK|SYNTAX:\")\"->/u _:\" \" LINK|SYNTAX:\"[\"->/v LINK:\"m\"->/v LINK|SYNTAX:\"](\"->/v LINK|SYNTAX:\"/v\"->/v LINK|SYNTAX:\")\"->/v",
        ],
        &[
            "- | Paragraph | LINK|SYNTAX:\"[\"->/u LINK:\"l\"->/u LINK|SYNTAX:\"](\"->/u LINK|SYNTAX:\"/u\"->/u LINK|SYNTAX:\")\"->/u _:\" \" LINK:\"m\"->/v",
        ],
    );
}

#[test]
fn caret_in_link_reveals_its_target() {
    check_with_reveal(
        "[l](/u) ![i](/p)",
        1..1,
        &["- | Paragraph | LINK:\"l\"->/u _:\" \" IMAGE:\"i\"->/p"],
        &[
            "- | Paragraph | LINK|SYNTAX:\"[\"->/u LINK:\"l\"->/u LINK|SYNTAX:\"](\"->/u LINK|SYNTAX:\"/u\"->/u LINK|SYNTAX:\")\"->/u _:\" \" IMAGE|SYNTAX:\"![\"->/p IMAGE:\"i\"->/p IMAGE|SYNTAX:\"](\"->/p IMAGE|SYNTAX:\"/p\"->/p IMAGE|SYNTAX:\")\"->/p",
        ],
        &[
            "- | Paragraph | LINK|SYNTAX:\"[\"->/u LINK:\"l\"->/u LINK|SYNTAX:\"](\"->/u LINK|SYNTAX:\"/u\"->/u LINK|SYNTAX:\")\"->/u _:\" \" IMAGE:\"i\"->/p",
        ],
    );
}

#[test]
fn code_span_and_inline_math() {
    check_with_reveal(
        "`c` $m$ ~~s~~",
        4..4,
        &[
            "- | Paragraph | CODE:\"c\" _:\" \" MATH|SYNTAX:\"$\" MATH:\"m\" MATH|SYNTAX:\"$\" _:\" \" STRIKETHROUGH:\"s\"",
        ],
        &[
            "- | Paragraph | CODE|SYNTAX:\"`\" CODE:\"c\" CODE|SYNTAX:\"`\" _:\" \" MATH|SYNTAX:\"$\" MATH:\"m\" MATH|SYNTAX:\"$\" _:\" \" STRIKETHROUGH|SYNTAX:\"~~\" STRIKETHROUGH:\"s\" STRIKETHROUGH|SYNTAX:\"~~\"",
        ],
        &[
            "- | Paragraph | CODE:\"c\" _:\" \" MATH|SYNTAX:\"$\" MATH:\"m\" MATH|SYNTAX:\"$\" _:\" \" STRIKETHROUGH:\"s\"",
        ],
    );
}

#[test]
fn escape_revealed() {
    check_with_reveal(
        "a \\* b \\* c",
        3..3,
        &["- | Paragraph | _:\"a \" _:\"* b \" _:\"* c\""],
        &["- | Paragraph | _:\"a \" SYNTAX:\"\\\\\" _:\"* b \" SYNTAX:\"\\\\\" _:\"* c\""],
        &["- | Paragraph | _:\"a \" SYNTAX:\"\\\\\" _:\"* b \" _:\"* c\""],
    );
}

#[test]
fn fence_lines_revealed() {
    check_with_reveal(
        "```rust\ncode\n```",
        5..5,
        &["- | Code(rust) | CODE:\"code\""],
        &[
            "- | Code(rust) | CODE|SYNTAX:\"```\" CODE|SYNTAX:\"rust\" CODE:\"\\n\" CODE:\"code\" CODE:\"\\n\" CODE|SYNTAX:\"```\"",
        ],
        &[
            "- | Code(rust) | CODE|SYNTAX:\"```\" CODE|SYNTAX:\"rust\" CODE:\"\\n\" CODE:\"code\" CODE:\"\\n\" CODE|SYNTAX:\"```\"",
        ],
    );
}

#[test]
fn fence_lines_revealed_in_quote() {
    check_with_reveal(
        "> ```rust\n> code\n> ```",
        8..8,
        &["Q | Code(rust) | CODE:\"code\""],
        &[
            "Q | Code(rust) | SYNTAX:\"> \" CODE|SYNTAX:\"```\" CODE|SYNTAX:\"rust\" CODE:\"\\n\" CODE|SYNTAX:\"> \" CODE:\"code\" CODE:\"\\n\" CODE|SYNTAX:\"> \" CODE|SYNTAX:\"```\"",
        ],
        &[
            "Q | Code(rust) | CODE|SYNTAX:\"```\" CODE|SYNTAX:\"rust\" CODE:\"\\n\" CODE:\"code\" CODE:\"\\n\" CODE|SYNTAX:\"```\"",
        ],
    );
}

#[test]
fn math_and_html_unchanged_by_reveal() {
    check_with_reveal(
        "$$\na\n$$",
        3..3,
        &[
            "- | MathBlock | MATH|SYNTAX:\"$$\" MATH:\"\\n\" MATH:\"a\" MATH:\"\\n\" MATH|SYNTAX:\"$$\"",
        ],
        &[
            "- | MathBlock | MATH|SYNTAX:\"$$\" MATH:\"\\n\" MATH:\"a\" MATH:\"\\n\" MATH|SYNTAX:\"$$\"",
        ],
        &[
            "- | MathBlock | MATH|SYNTAX:\"$$\" MATH:\"\\n\" MATH:\"a\" MATH:\"\\n\" MATH|SYNTAX:\"$$\"",
        ],
    );
}

#[test]
fn cjk_emoji_revealed() {
    // Byte 7 is `中文 |**粗体😀**` (immediately outside opening `**`), so byte 9
    // enters the bold span (`中文 **|粗体😀**`) and reveals its delimiters.
    check_with_reveal(
        "中文 **粗体😀** x\n",
        9..9,
        &["- | Paragraph | _:\"中文 \" STRONG:\"粗体😀\" _:\" x\""],
        &[
            "- | Paragraph | _:\"中文 \" STRONG|SYNTAX:\"**\" STRONG:\"粗体😀\" STRONG|SYNTAX:\"**\" _:\" x\"",
        ],
        &[
            "- | Paragraph | _:\"中文 \" STRONG|SYNTAX:\"**\" STRONG:\"粗体😀\" STRONG|SYNTAX:\"**\" _:\" x\"",
        ],
    );
}
