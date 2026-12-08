//! The shape of resolved inline nodes (docs §6.3), Unicode flanking, line
//! breaks and container prefixes.

// Tests may unwrap and panic freely.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod inline_support;

use inline_support::{assert_inline_lossless, html, inline_sexp, resolved};
use pica_markdown::{DialectFlags, RedElement, SyntaxKind};

fn pica(text: &str) -> String {
    inline_sexp(text, DialectFlags::pica())
}

#[test]
fn formatting_nodes_have_delimiters_and_content() {
    assert_eq!(
        pica("*a*\n"),
        r#"(Emphasis (OpenDelim "*") "a" (CloseDelim "*"))"#
    );
    assert_eq!(
        pica("***a***\n"),
        r#"(Emphasis (OpenDelim "*") (Strong (OpenDelim "**") "a" (CloseDelim "**")) (CloseDelim "*"))"#
    );
    assert_eq!(
        pica("~~a~~\n"),
        r#"(Strikethrough (OpenDelim "~~") "a" (CloseDelim "~~"))"#
    );
    assert_eq!(
        pica("x^2^\n"),
        r#""x" (Superscript (OpenDelim "^") "2" (CloseDelim "^"))"#
    );
    assert_eq!(
        pica("`a b`\n"),
        r#"(CodeSpan (OpenDelim "`") "a" " " "b" (CloseDelim "`"))"#
    );
    assert_eq!(
        pica("$a$\n"),
        r#"(InlineMath (OpenMathDelim "$") (MathBody "a") (CloseMathDelim "$"))"#
    );
    assert_eq!(
        pica("\\(a\\)\n"),
        r#"(InlineMath (OpenMathDelim "\\" "(") (MathBody "a") (CloseMathDelim "\\" ")"))"#
    );
}

#[test]
fn links_and_images_keep_every_part() {
    assert_eq!(
        pica("[t *x*]( /u  \"ti\" )\n"),
        r#"(Link (LinkText "[" "t" " " (Emphasis (OpenDelim "*") "x" (CloseDelim "*")) "]") "(" " " (Destination "/" "u") "  " (Title "\"" "ti" "\"") " " ")")"#
    );
    assert_eq!(
        pica("![a](<b c>)\n"),
        r#"(Image "!" (LinkText "[" "a" "]") "(" (Destination "<" "b" " " "c" ">") ")")"#
    );
    assert_eq!(
        pica("[a][b]\n\n[b]: /u\n"),
        r#"(Link (LinkText "[" "a" "]") (RefLabel "[" "b" "]"))"#
    );
    assert_eq!(
        pica("[a][]\n\n[a]: /u\n"),
        r#"(Link (LinkText "[" "a" "]") (RefLabel "[" "]"))"#
    );
    assert_eq!(pica("[a]\n\n[a]: /u\n"), r#"(Link (LinkText "[" "a" "]"))"#);
    assert_eq!(
        pica("[a]\n"),
        r#""[" "a" "]""#,
        "an unresolved reference stays plain tokens"
    );
}

#[test]
fn atoms_are_nodes() {
    assert_eq!(pica("\\*\n"), r#"(Escape "\\" "*")"#);
    assert_eq!(pica("&amp;\n"), r#"(CharacterReference "&" "amp" ";")"#);
    assert_eq!(
        pica("<http://a.b>\n"),
        r#"(Autolink "<" "http" ":" "/" "/" "a" "." "b" ">")"#
    );
    assert_eq!(
        pica("a <b x=\"y\">\n"),
        r#""a" " " (InlineHtml "<" "b" " " "x" "=" "\"" "y" "\"" ">")"#
    );
    assert_eq!(
        pica("a[^1]\n\n[^1]: n\n"),
        r#""a" (FootnoteRef (FootnoteMarker "[" "^" (FootnoteId "1") "]"))"#
    );
    assert_eq!(pica("&nope;\n"), r#""&" "nope" ";""#);
}

#[test]
fn delimiter_runs_are_split_but_never_lost() {
    assert_eq!(
        pica("**a*\n"),
        r#""*" (Emphasis (OpenDelim "*") "a" (CloseDelim "*"))"#
    );
    assert_eq!(
        pica("*a**\n"),
        r#"(Emphasis (OpenDelim "*") "a" (CloseDelim "*")) "*""#
    );
}

#[test]
fn unicode_flanking_uses_general_categories() {
    let cm = DialectFlags::commonmark();
    assert_eq!(
        html("**中文**标点\n", cm),
        "<p><strong>中文</strong>标点</p>\n"
    );
    // CJK punctuation is `P*`: the closing run is not right-flanking.
    assert_eq!(html("**中文。**标点\n", cm), "<p>**中文。**标点</p>\n");
    assert_eq!(
        html("**中文。** 标点\n", cm),
        "<p><strong>中文。</strong> 标点</p>\n"
    );
    assert_eq!(html("_中文_标点\n", cm), "<p>_中文_标点</p>\n");
    assert_eq!(html("_中文_ 标点\n", cm), "<p><em>中文</em> 标点</p>\n");
    // Emoji are `So` and count as punctuation.
    assert_eq!(html("**🙂**x\n", cm), "<p>**🙂**x</p>\n");
    assert_eq!(html("**🙂** x\n", cm), "<p><strong>🙂</strong> x</p>\n");
    assert_eq!(html("🙂*a*🙂\n", cm), "<p>🙂<em>a</em>🙂</p>\n");
    // A no-break space and an ideographic space are whitespace.
    assert_eq!(html("a*\u{a0}b*\n", cm), "<p>a*\u{a0}b*</p>\n");
    assert_eq!(html("*a*\u{3000}b\n", cm), "<p><em>a</em>\u{3000}b</p>\n");
    // Combining marks stay with their base letter.
    assert_eq!(html("*e\u{301}*\n", cm), "<p><em>e\u{301}</em></p>\n");

    // With the CJK-friendly amendments on, only the CJK cases move: a run
    // next to CJK punctuation and CJK text becomes flanking. Everything
    // else, including emoji and the whitespace cases, is unchanged.
    let mut cjk = DialectFlags::commonmark();
    cjk.cjk_friendly_emphasis = true;
    assert_eq!(
        html("**中文**标点\n", cjk),
        "<p><strong>中文</strong>标点</p>\n"
    );
    assert_eq!(
        html("**中文。**标点\n", cjk),
        "<p><strong>中文。</strong>标点</p>\n"
    );
    assert_eq!(
        html("**中文。** 标点\n", cjk),
        "<p><strong>中文。</strong> 标点</p>\n"
    );
    assert_eq!(html("_中文_标点\n", cjk), "<p>_中文_标点</p>\n");
    assert_eq!(html("_中文_ 标点\n", cjk), "<p><em>中文</em> 标点</p>\n");
    for text in [
        "**🙂**x\n",
        "**🙂** x\n",
        "🙂*a*🙂\n",
        "a*\u{a0}b*\n",
        "*a*\u{3000}b\n",
        "*e\u{301}*\n",
    ] {
        assert_eq!(html(text, cjk), html(text, cm), "{text:?}");
    }
}

#[test]
fn crlf_line_breaks() {
    let cm = DialectFlags::commonmark();
    assert_eq!(html("a  \r\nb\r\n", cm), "<p>a<br />\nb</p>\n");
    assert_eq!(html("a\r\nb\r\n", cm), "<p>a\nb</p>\n");
    assert_eq!(html("a\\\r\nb\r\n", cm), "<p>a<br />\nb</p>\n");
    assert_eq!(html("a \r\n   b\r\n", cm), "<p>a\nb</p>\n");
    assert_eq!(html("a\rb\r", cm), "<p>a\nb</p>\n");
    assert_eq!(
        inline_sexp("a  \r\nb\r\n", cm),
        r#""a" (HardBreak "  " "\r\n") "b""#
    );
    assert_eq!(
        inline_sexp("a\\\r\n  b\r\n", cm),
        r#""a" (HardBreak "\\" "\r\n" "  ") "b""#
    );
    assert_eq!(
        inline_sexp("a\r\n b\r\n", cm),
        r#""a" (SoftBreak "\r\n" " ") "b""#
    );
    for text in [
        "a  \r\nb\r\n",
        "> a\r\n> b\r\n",
        "- a\\\r\n  b\r\n",
        "a\rb\r",
    ] {
        assert_inline_lossless(text, cm);
    }
}

#[test]
fn container_prefixes_belong_to_the_line_break() {
    let pica = DialectFlags::pica();
    assert_eq!(
        inline_sexp("> a\n>   b\n", pica),
        r#""a" (SoftBreak "\n" (ContainerPrefix (QuoteMarker ">" " ")) "  ") "b""#
    );
    assert_eq!(
        inline_sexp("- a  \n  b\n", pica),
        r#""a" (HardBreak "  " "\n" (ContainerPrefix "  ")) "b""#
    );
    assert_eq!(
        inline_sexp("> - a\\\n>   b\n", pica),
        r#""a" (HardBreak "\\" "\n" (ContainerPrefix (QuoteMarker ">" " ") "  ")) "b""#
    );
    // A construct that spans lines keeps the prefix inside it.
    assert_eq!(
        inline_sexp("> `a\n> b`\n", pica),
        r#"(CodeSpan (OpenDelim "`") "a" "\n" (ContainerPrefix (QuoteMarker ">" " ")) "b" (CloseDelim "`"))"#
    );
    assert_eq!(
        html("> `a\n> b` and *c\n> d*\n", pica),
        "<blockquote>\n<p><code>a b</code> and <em>c\nd</em></p>\n</blockquote>\n"
    );
    assert_eq!(
        html("- a\n  b\n  - c\n    d\n", pica),
        "<ul>\n<li>a\nb\n<ul>\n<li>c\nd</li>\n</ul>\n</li>\n</ul>\n"
    );
    // Prefixes never change which text is emphasised.
    assert_eq!(
        html("> *a\n> b*\n", pica),
        "<blockquote>\n<p><em>a\nb</em></p>\n</blockquote>\n"
    );
    // A lazy continuation line has no prefix at all.
    assert_eq!(
        html("> a\nb\n", pica),
        "<blockquote>\n<p>a\nb</p>\n</blockquote>\n"
    );
}

#[test]
fn headings_and_table_cells_resolve_too() {
    let pica = DialectFlags::pica();
    assert_eq!(
        html("# a *b* `c`\n\nsetext *x*\ny\n---\n", pica),
        "<h1>a <em>b</em> <code>c</code></h1>\n<h2>setext <em>x</em>\ny</h2>\n"
    );
    let all = resolved("| *a* | [b](/c) |\n|---|---|\n| `d` | e |\n", pica);
    assert_eq!(all.len(), 4);
    let kinds: Vec<Vec<SyntaxKind>> = all
        .iter()
        .map(|node| {
            node.children()
                .filter_map(|child| match child {
                    RedElement::Node(node) => Some(node.kind()),
                    RedElement::Token(_) => None,
                })
                .collect()
        })
        .collect();
    assert_eq!(
        kinds,
        vec![
            vec![SyntaxKind::Emphasis],
            vec![SyntaxKind::Link],
            vec![SyntaxKind::CodeSpan],
            vec![],
        ]
    );
}

#[test]
fn nesting_depth_is_capped() {
    let depth = 300;
    let text = format!("{}a{}\n", "*a ".repeat(depth), " a*".repeat(depth));
    assert_inline_lossless(&text, DialectFlags::pica());
    let nested = format!("{}x{}\n", "[".repeat(depth), "](/u)".repeat(depth));
    assert_inline_lossless(&nested, DialectFlags::pica());
    let rendered = html(&text, DialectFlags::pica());
    assert!(rendered.starts_with("<p><em>a <em>a "));
}

/// Asserts that every `Destination`, `Title`, `RefLabel` and `LinkText` sits
/// directly in a `Link` or `Image`, and that it lies inside that node.
fn assert_link_parts_belong_to_their_node(text: &str, dialect: DialectFlags) {
    let mut stack = resolved(text, dialect);
    while let Some(node) = stack.pop() {
        let part = matches!(
            node.kind(),
            SyntaxKind::Destination
                | SyntaxKind::Title
                | SyntaxKind::RefLabel
                | SyntaxKind::LinkText
        );
        if part {
            let parent = node.parent().expect("a part has a parent");
            assert!(
                matches!(parent.kind(), SyntaxKind::Link | SyntaxKind::Image),
                "{:?} sits in {:?}",
                node.kind(),
                parent.kind()
            );
            let (inner, outer) = (node.range(), parent.range());
            assert!(outer.start <= inner.start && inner.end <= outer.end);
        }
        stack.extend(node.child_nodes());
    }
}

#[test]
fn a_span_over_the_depth_cap_takes_its_nested_spans_with_it() {
    let text = format!(
        "a {}[see ![b](evil)](good){}\n",
        "*a ".repeat(62),
        " c*".repeat(62)
    );
    assert_inline_lossless(&text, DialectFlags::pica());
    assert_link_parts_belong_to_their_node(&text, DialectFlags::pica());
    let rendered = html(&text, DialectFlags::pica());
    // The text of the dropped link stays; no link or image points anywhere.
    assert!(!rendered.contains("href=") && !rendered.contains("src="));
    assert!(rendered.contains("[see ![b](evil)](good)"), "{rendered}");
}

#[test]
fn nested_images_beyond_the_cap_keep_their_text() {
    let text = format!("{}x{}\n", "![".repeat(70), "](u)".repeat(70));
    assert_inline_lossless(&text, DialectFlags::pica());
    assert_link_parts_belong_to_their_node(&text, DialectFlags::pica());
    let rendered = html(&text, DialectFlags::pica());
    assert!(rendered.contains('x'), "{rendered}");
}
