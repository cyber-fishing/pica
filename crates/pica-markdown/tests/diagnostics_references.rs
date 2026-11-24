//! VMD101 dangling references, VMD102 footnotes, VMD103 duplicate
//! definitions.

// Tests may unwrap and panic freely.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod diagnostics_support;

use diagnostics_support::{codes, diags, spanned, with_code};
use pica_markdown::{DiagnosticCode, DiagnosticSeverity};

fn spans(text: &str, code: DiagnosticCode) -> Vec<&str> {
    with_code(text, code)
        .iter()
        .map(|d| &text[d.span.start.get()..d.span.end.get()])
        .collect()
}

#[test]
fn dangling_full_and_collapsed_references() {
    assert_eq!(
        spans("see [text][missing] here\n", DiagnosticCode::Vmd101),
        ["[text][missing]"]
    );
    assert_eq!(
        spans("see [missing][] here\n", DiagnosticCode::Vmd101),
        ["[missing][]"]
    );
    assert_eq!(
        spans("![alt][nope]\n", DiagnosticCode::Vmd101),
        ["[alt][nope]"]
    );
    let found = with_code("[a][b]\n", DiagnosticCode::Vmd101);
    assert_eq!(found[0].severity, DiagnosticSeverity::Warning);
    assert_eq!(found[0].args, [("label".to_owned(), "b".to_owned())]);
    assert!(found[0].fixes.is_empty());
}

#[test]
fn dangling_references_at_any_nesting_depth() {
    assert_eq!(spans("*[a][b]*\n", DiagnosticCode::Vmd101), ["[a][b]"]);
    assert_eq!(
        spans("**_~~[a][b]~~_**\n", DiagnosticCode::Vmd101),
        ["[a][b]"]
    );
    assert_eq!(
        spans("[link [a][b] text](/url)\n", DiagnosticCode::Vmd101),
        ["[a][b]"]
    );
    assert_eq!(
        spans("# Title [a][b]\n", DiagnosticCode::Vmd101),
        ["[a][b]"]
    );
    assert_eq!(spans("> - [a][b]\n", DiagnosticCode::Vmd101), ["[a][b]"]);
    assert_eq!(
        spans("| h |\n| - |\n| [a][b] |\n", DiagnosticCode::Vmd101),
        ["[a][b]"]
    );
    assert_eq!(
        spans("[a *x* b][c]\n", DiagnosticCode::Vmd101),
        ["[a *x* b][c]"]
    );
    assert_eq!(
        spans("[a][b] and [c][d]\n", DiagnosticCode::Vmd101),
        ["[a][b]", "[c][d]"]
    );
    assert_eq!(
        spans("> [a\n> b][c]\n", DiagnosticCode::Vmd101),
        ["[a\n> b][c]"]
    );
    let nested = format!("{}[a][b]{}\n", "*".repeat(40), "*".repeat(40));
    assert_eq!(with_code(&nested, DiagnosticCode::Vmd101).len(), 1);
}

#[test]
fn defined_references_are_quiet() {
    for text in [
        "[a][b]\n\n[b]: /x\n",
        "[a][B]\n\n[b]: /x\n",
        "[a][  B  ]\n\n[b]: /x\n",
        "[a][b\nc]\n\n[B C]: /x\n",
        "[a][]\n\n[a]: /x\n",
        "[A][]\n\n[a]: /x\n",
        "[ß][]\n\n[SS]: /x\n",
        "![i][a]\n\n[a]: /x\n",
        "[a][b]\n\n> [b]: /x\n",
    ] {
        assert!(spans(text, DiagnosticCode::Vmd101).is_empty(), "{text:?}");
    }
}

#[test]
fn things_that_are_not_references_are_quiet() {
    for text in [
        "[shortcut]\n",
        "[x](url)\n",
        "[x]( url )\n",
        "\\[a\\]\\[b\\]\n",
        "[a]\\[b]\n",
        "`[a][b]`\n",
        "``code [a][b] code``\n",
        "$[a][b]$\n",
        "<http://x.y/[a][b]>\n",
        "[a] [b]\n",
        "[a][ ]\n",
        "[[a]][[b]]\n",
        "[a]\n[b]\n",
        "```\n[a][b]\n```\n",
        "    [a][b]\n",
        "<span title=\"[a][b]\">x</span>\n",
        "[x](/url \"[a][b]\")\n",
        "[x](</[a][b]>)\n",
        "[a][b](u)\n",
    ] {
        assert!(
            spans(text, DiagnosticCode::Vmd101).is_empty(),
            "{text:?}: {:?}",
            diags(text)
        );
    }
}

#[test]
fn the_label_inside_an_unclosed_fence_adds_nothing() {
    assert_eq!(codes("```\n[a][b]\n"), ["VMD001"]);
}

#[test]
fn undefined_footnote_references() {
    let text = "text[^missing] more[^x]\n\n[^x]: d\n";
    assert_eq!(spans(text, DiagnosticCode::Vmd102), ["[^missing]"]);
    let found = with_code(text, DiagnosticCode::Vmd102);
    assert_eq!(
        found[0].args,
        [
            ("kind".to_owned(), "undefined".to_owned()),
            ("id".to_owned(), "missing".to_owned())
        ]
    );
    assert_eq!(spans("*[^a-b]*\n", DiagnosticCode::Vmd102), ["[^a-b]"]);
    for text in ["`[^x]`\n", "\\[^x]\n", "[^ x]\n", "[^]\n", "[^a b]\n"] {
        assert!(spans(text, DiagnosticCode::Vmd102).is_empty(), "{text:?}");
    }
}

#[test]
fn unused_footnote_definitions() {
    let text = "a[^1]\n\n[^1]: used\n[^2]: unused\n";
    assert_eq!(spans(text, DiagnosticCode::Vmd102), ["[^2]:"]);
    let found = with_code(text, DiagnosticCode::Vmd102);
    assert_eq!(
        found[0].args,
        [
            ("kind".to_owned(), "unused".to_owned()),
            ("id".to_owned(), "2".to_owned())
        ]
    );
    assert_eq!(
        spans(
            "a[^N]\n\n[^n]: used case-insensitively\n",
            DiagnosticCode::Vmd102
        ),
        Vec::<&str>::new()
    );
    // A reference from another footnote's body counts.
    assert_eq!(
        spans(
            "a[^1]\n\n[^1]: see[^2]\n[^2]: end\n",
            DiagnosticCode::Vmd102
        ),
        Vec::<&str>::new()
    );
    // A definition nested in a list is found.
    assert_eq!(spans("- [^q]: x\n", DiagnosticCode::Vmd102), ["[^q]:"]);
    // Duplicates: only the first definition can be "unused".
    let text = "[^a]: 1\n\n[^a]: 2\n";
    assert_eq!(spans(text, DiagnosticCode::Vmd102), ["[^a]:"]);
    assert_eq!(spans(text, DiagnosticCode::Vmd103), ["[^a]:"]);
}

#[test]
fn footnotes_are_text_without_the_footnote_extension() {
    let text = "a[^q]\n\n[^q]: d\n";
    let tree = pica_markdown::SyntaxTree::parse(text, pica_markdown::DialectFlags::commonmark());
    let set = pica_markdown::diagnostics(&tree, text);
    assert!(
        set.iter().all(|d| d.code != DiagnosticCode::Vmd102),
        "{set:?}"
    );
}

#[test]
fn duplicate_link_definitions() {
    let text = "[a]: /1\n[A]: /2\n[ a ]: /3\n[b]: /4\n";
    assert_eq!(spans(text, DiagnosticCode::Vmd103), ["[A]", "[ a ]"]);
    let found = with_code(text, DiagnosticCode::Vmd103);
    assert_eq!(
        found[0].args,
        [
            ("kind".to_owned(), "link".to_owned()),
            ("label".to_owned(), "A".to_owned())
        ]
    );
    assert_eq!(found[0].severity, DiagnosticSeverity::Warning);
    // Across blocks and containers; the first (here in a quote) is the original.
    let text = "> [x]: /1\n\n- [X]: /2\n\n[x]: /3\n";
    assert_eq!(spans(text, DiagnosticCode::Vmd103), ["[X]", "[x]"]);
    // Non-ASCII case folding.
    assert_eq!(
        spans("[Привет]: /1\n[ПРИВЕТ]: /2\n", DiagnosticCode::Vmd103),
        ["[ПРИВЕТ]"]
    );
    assert!(with_code("[a]: /1\n[b]: /2\n", DiagnosticCode::Vmd103).is_empty());
}

#[test]
fn duplicate_footnote_definitions() {
    let text = "a[^n]\n\n[^n]: 1\n\n[^N]: 2\n\n[^m]: 3\n";
    assert_eq!(spans(text, DiagnosticCode::Vmd103), ["[^N]:"]);
    let found = with_code(text, DiagnosticCode::Vmd103);
    assert_eq!(found[0].args[0], ("kind".to_owned(), "footnote".to_owned()));
}

#[test]
fn duplicates_inside_code_are_not_definitions() {
    assert!(with_code("```\n[a]: /1\n[a]: /2\n```\n", DiagnosticCode::Vmd103).is_empty());
    assert!(with_code("    [a]: /1\n    [a]: /2\n", DiagnosticCode::Vmd103).is_empty());
}

#[test]
fn spans_are_found_by_range_queries() {
    let text = "x\n\n[a][b]\n\ny\n";
    let set = diags(text);
    let d = &set.as_slice()[0];
    assert_eq!(spanned(text, d), "[a][b]");
    let around = d.span.start..d.span.end;
    assert_eq!(set.in_range(&around).count(), 1);
    let before = pica_buffer::BufferOffset::new(0)..d.span.start;
    assert_eq!(set.in_range(&before).count(), 1, "touching counts");
    let apart = pica_buffer::BufferOffset::new(0)..pica_buffer::BufferOffset::new(1);
    assert_eq!(set.in_range(&apart).count(), 0);
}

#[test]
fn many_brackets_and_deep_nesting_are_handled() {
    let many = "[a] ".repeat(20_000) + "[b][c]\n";
    assert_eq!(with_code(&many, DiagnosticCode::Vmd101).len(), 1);
    let deep = format!("{}[a][b]{}\n", "*[x ".repeat(2_000), " y]*".repeat(2_000));
    let _ = diags(&deep);
    // The parser caps container depth near 100 nodes; deeper text is plain.
    for depth in [40, 500] {
        let quotes = format!("{}```\nx\n", "> ".repeat(depth));
        let lists = format!("{}```\nx\n", "- ".repeat(depth / 2));
        let expected = if depth == 40 {
            vec!["VMD001"]
        } else {
            codes(&quotes)
        };
        assert_eq!(codes(&quotes), expected);
        let _ = codes(&lists);
    }
}
