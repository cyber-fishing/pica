//! Live-WYSIWYG fold rules on real Markdown: the display text with nothing
//! revealed.

// Tests assert with unwrap and expect on purpose; a failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod display_map_common;

use display_map_common::{all_folds, fold_kinds, live, shown};
use pica_editor::FoldKind;

#[test]
fn atx_headings() {
    assert_eq!(shown("# Title\n"), "Title\n");
    assert_eq!(shown("###### Deep\n"), "Deep\n");
    assert_eq!(shown("## Title ##\n"), "Title\n");
    assert_eq!(shown("## Title ##  \n"), "Title  \n");
    assert_eq!(shown("#   spaced\n"), "spaced\n");
    assert_eq!(shown("# 你好，世界 😀\n"), "你好，世界 😀\n");
    assert_eq!(shown("# a\r\n# b\r\n"), "a\r\nb\r\n");
    assert_eq!(shown("#\n"), "\n");
    assert_eq!(shown("# Title"), "Title");
}

#[test]
fn setext_headings_fold_their_underline() {
    assert_eq!(shown("Setext\n===\n"), "Setext\n");
    assert_eq!(shown("Setext\n---\n"), "Setext\n");
    assert_eq!(shown("Setext **b**\n==="), "Setext b");
    assert_eq!(shown("Setext\r\n  ===  \r\n"), "Setext\r\n");
    assert_eq!(shown("> Setext\n> ===\n"), "Setext\n");
    assert_eq!(shown("Line 1\nLine 2\n---\n"), "Line 1\nLine 2\n");
}

#[test]
fn blocks_without_folds_stay_source() {
    let table = "| a | b |\n|---|---|\n| *c* | d |\n";
    assert_eq!(shown(table), table);
    let math = "$$\nx^2\n$$\n";
    assert_eq!(shown(math), math);
    let html = "<div>\n*x*\n</div>\n";
    assert_eq!(shown(html), html);
    let frontmatter = "---\ntitle: x\n---\n\n# h\n";
    assert_eq!(shown(frontmatter), "---\ntitle: x\n---\n\nh\n");
}

#[test]
fn link_definitions_html_comments_and_indented_code_fold() {
    // Link reference definitions hide in Live (unrevealed) and Reading modes.
    assert_eq!(shown("[a]: /u \"t\"\n"), "\n");
    assert_eq!(shown("[a]: /u \"t\""), "");
    assert_eq!(shown("[a]:\n  /u\n  \"t\"\n"), "\n");
    assert_eq!(shown("> [a]:\n> /u\n"), "\n");

    // Block and inline HTML comments hide; non-comment HTML stays visible.
    assert_eq!(shown("<!-- hidden -->\n"), "\n");
    assert_eq!(shown("<!--\nmulti\nline\n-->\n"), "\n");
    assert_eq!(shown("> <!--\n> quoted\n> -->\n"), "\n");
    assert_eq!(shown("Hello <!-- note --> world\n"), "Hello  world\n");
    assert_eq!(shown("<div>\nhi\n</div>\n"), "<div>\nhi\n</div>\n");
    assert_eq!(shown("a <b>bold</b> c\n"), "a <b>bold</b> c\n");

    // 4-space indented code blocks fold their 4 leading columns, keeping extra indent.
    assert_eq!(shown("    indented *code*\n"), "indented *code*\n");
    assert_eq!(
        shown("    line1\n      nested\n\n    line2\n"),
        "line1\n  nested\n\nline2\n"
    );
    assert_eq!(shown("\ttabbed\n  \tmixed\n"), "tabbed\nmixed\n");
}

#[test]
fn thematic_breaks_fold_the_marker_but_preserve_the_line_ending() {
    for (source, expected) in [
        ("text\n\n---\n", "text\n\n\n"),
        ("\n---\n", "\n\n"),
        ("***\n", "\n"),
        ("___\n", "\n"),
        ("- - -\r\n", "\r\n"),
        ("  ***  \n", "\n"),
        ("text\n\n---", "text\n\n"),
        ("> ---\n", "\n"),
        ("前🙂\n\n---\n后\n", "前🙂\n\n\n后\n"),
        // Setext headings fold their underline; frontmatter and table delimiters
        // are different CST nodes and stay untouched by thematic breaks.
        ("Setext\n---\n", "Setext\n"),
        ("---\ntitle: x\n---\n", "---\ntitle: x\n---\n"),
        ("a | b\n--- | ---\n", "a | b\n--- | ---\n"),
        ("--\n", "--\n"),
        // At byte zero the Pica frontmatter dialect owns this spelling.
        ("---\n", "---\n"),
    ] {
        assert_eq!(shown(source), expected, "source {source:?}");
    }
    let (rope, map) = live("text\n\n---\n", &[]);
    assert_eq!(fold_kinds(rope.len(), &map), vec![FoldKind::BlockMarker]);
}

#[test]
fn quotes_and_continuation_lines() {
    assert_eq!(shown("> a\n"), "a\n");
    assert_eq!(shown("> a\n> b\n"), "a\nb\n");
    assert_eq!(shown("> a\nlazy\n"), "a\nlazy\n");
    assert_eq!(shown("> > nested\n"), "nested\n");
    assert_eq!(shown("> a\n> > b\ncont\n"), "a\nb\ncont\n");
    assert_eq!(shown("> 你好\r\n> 😀\r\n"), "你好\r\n😀\r\n");
    assert_eq!(shown(">a\n"), "a\n");
    assert_eq!(shown("> # h\n"), "h\n");
}

#[test]
fn lists_tasks_and_continuations() {
    assert_eq!(shown("- a\n- b\n"), "a\nb\n");
    assert_eq!(shown("1. a\n2. b\n"), "a\nb\n");
    assert_eq!(shown("-   wide\n"), "wide\n");
    assert_eq!(shown("- a\n  b\n"), "a\nb\n");
    assert_eq!(shown("1. a\r\n   b\r\n"), "a\r\nb\r\n");
    assert_eq!(shown("- [ ] todo\n- [x] done\n"), "todo\ndone\n");
    assert_eq!(shown("- a\n  - b\n"), "a\nb\n");
    assert_eq!(shown("> - [ ] q\n>   more\n"), "q\nmore\n");
    assert_eq!(shown("- 你好 *x*\n"), "你好 x\n");
}

#[test]
fn fenced_code() {
    assert_eq!(shown("```rs\ncode *x*\n```\n"), "code *x*\n");
    assert_eq!(shown("~~~\ncode\n~~~\n"), "code\n");
    assert_eq!(shown("```\nunclosed\n"), "unclosed\n");
    assert_eq!(shown("```\n```\n"), "");
    assert_eq!(
        shown("  ``` rs x\n  code\n  ```  \nafter\n"),
        "  code\nafter\n"
    );
    assert_eq!(shown("> ```rs\n> code\n> ```\n"), "code\n");
    assert_eq!(shown("```\r\n你好\r\n```\r\n"), "你好\r\n");
    assert_eq!(shown("```\ncode\n```"), "code\n");
    let (rope, map) = live("```\nx\n```\n", &[]);
    assert!(
        fold_kinds(rope.len(), &map)
            .iter()
            .all(|kind| *kind == FoldKind::CodeFence)
    );
}

#[test]
fn inline_delimiters_and_nesting() {
    assert_eq!(shown("*a*\n"), "a\n");
    assert_eq!(shown("_a_ __b__\n"), "a b\n");
    assert_eq!(shown("**bold**\n"), "bold\n");
    assert_eq!(shown("~~gone~~ ~x~\n"), "gone x\n");
    assert_eq!(shown("`code`\n"), "code\n");
    assert_eq!(shown("`` a`b ``\n"), " a`b \n");
    assert_eq!(shown("*a **b** c*\n"), "a b c\n");
    assert_eq!(shown("***both***\n"), "both\n");
    assert_eq!(shown("**a *b* `c` ~~d~~**\n"), "a b c d\n");
    assert_eq!(shown("x^sup^ y\n"), "xsup y\n");
    assert_eq!(shown("**你好** *😀*\r\n"), "你好 😀\r\n");
    assert_eq!(shown("2 * 3 * 4\n"), "2 * 3 * 4\n");
    assert_eq!(shown("**unclosed\n"), "**unclosed\n");
    assert_eq!(
        shown("$x*y*$ and <b>i</b> &amp; <http://x.y>\n"),
        "$x*y*$ and <b>i</b> &amp; <http://x.y>\n"
    );
    assert_eq!(shown("a[^1]\n"), "a[^1]\n");
    assert_eq!(shown("**a**\n**b**\n"), "a\nb\n");
}

#[test]
fn links_and_images() {
    assert_eq!(shown("[text](http://x.y)\n"), "text\n");
    assert_eq!(shown("[text](http://x.y \"title\")\n"), "text\n");
    assert_eq!(shown("![alt](p.png)\n"), "alt\n");
    assert_eq!(shown("![alt](p.png \"t\")\n"), "alt\n");
    assert_eq!(shown("a [*b*](u) c\n"), "a b c\n");
    assert_eq!(shown("[](u)\n"), "\n");
    assert_eq!(shown("[你好](u) ![😀](p)\r\n"), "你好 😀\r\n");
    assert_eq!(shown("[r][a] [a][] [a]\n\n[a]: /u \"t\"\n"), "r a a\n\n\n");
    assert_eq!(shown("[x][missing]\n"), "[x][missing]\n");
    assert_eq!(shown("[![i](p)](u)\n"), "i\n");
}

#[test]
fn escapes() {
    assert_eq!(shown("\\*not emphasis\\*\n"), "*not emphasis*\n");
    assert_eq!(shown("a \\# b \\\\ c\n"), "a # b \\ c\n");
    assert_eq!(shown("\\你\n"), "\\你\n");
}

#[test]
fn footnote_definitions_fold_their_marker() {
    assert_eq!(shown("a[^1]\n\n[^1]: note *e*\n"), "a[^1]\n\nnote e\n");
    assert_eq!(shown("  [^note]: 脚注\n"), "脚注\n");
    assert_eq!(shown("[^1]: foot\n\n    more\n"), "foot\n\nmore\n");
}

#[test]
fn folds_are_hidden_and_kinds_match_the_rule() {
    let (rope, map) = live("# h\n\n> *a* [l](u) \\*\n", &[]);
    let folds = all_folds(rope.len(), &map);
    assert!(folds.iter().all(|fold| fold.display_len == 0));
    assert_eq!(
        fold_kinds(rope.len(), &map),
        vec![
            FoldKind::BlockMarker,
            FoldKind::BlockMarker,
            FoldKind::InlineDelimiter,
            FoldKind::InlineDelimiter,
            FoldKind::LinkTarget,
            FoldKind::LinkTarget,
            FoldKind::Escape,
        ]
    );
}

#[test]
fn empty_and_blank_documents() {
    assert_eq!(shown(""), "");
    assert_eq!(shown("\n\n"), "\n\n");
    assert_eq!(shown("plain text\n"), "plain text\n");
}

#[test]
fn deeply_nested_documents_do_not_overflow_the_stack() {
    // The parser caps container nesting, so deeper markers stay as text; the
    // walk must still finish, and fold what the parser recognised.
    let quotes = format!("{}deep\n", "> ".repeat(300));
    let shown_quotes = shown(&quotes);
    assert!(shown_quotes.len() < quotes.len());
    assert!(shown_quotes.ends_with("deep\n"));
    let emphasis = format!("{}x{}\n", "*a ".repeat(200), "*".repeat(200));
    assert!(shown(&emphasis).len() <= emphasis.len());
    let lists = (0..20)
        .map(|i| format!("{}- x\n", "  ".repeat(i)))
        .collect::<String>();
    assert_eq!(shown(&lists), "x\n".repeat(20));
}

#[test]
fn folds_never_end_inside_a_grapheme_cluster() {
    // The closing `**` is followed by a combining mark: the cluster is
    // `*` + U+0301, so the fold that would end between them is dropped and
    // the delimiter stays visible.
    assert_eq!(shown("**a**\u{301}"), "a**\u{301}");
    assert_eq!(shown("*a*\u{301}"), "a*\u{301}");
    assert_eq!(shown("`a`\u{301}"), "a`\u{301}");
    // A mark before an opening delimiter is cut from the cluster of the
    // character it modifies, which stays whole.
    assert_eq!(shown("x\u{301}**a**"), "x\u{301}a");
    assert_eq!(shown("**a**\u{200d}"), "a**\u{200d}");
    // Ordinary neighbours are unaffected.
    assert_eq!(shown("**a**é"), "aé");
    assert_eq!(shown("**a**😀"), "a😀");
}
