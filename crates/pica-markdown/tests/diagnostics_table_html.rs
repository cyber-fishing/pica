//! VMD104 table rows and VMD204 unsafe HTML in documents.

// Tests may unwrap and panic freely.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod diagnostics_support;

use diagnostics_support::{apply, diags, spanned, with_code};
use pica_markdown::{CodeActionKind, DiagnosticCode, DialectFlags, SyntaxKind, SyntaxTree};

/// Counts the cells of every row of the first table of `text`.
fn row_cells(text: &str) -> Vec<usize> {
    let tree = SyntaxTree::parse(text, DialectFlags::pica());
    let mut rows = Vec::new();
    let mut stack = vec![tree.root()];
    while let Some(node) = stack.pop() {
        if matches!(
            node.kind(),
            SyntaxKind::TableHeaderRow | SyntaxKind::TableBodyRow
        ) {
            rows.push((
                node.range().start,
                node.child_nodes()
                    .filter(|c| c.kind() == SyntaxKind::TableCell)
                    .count(),
            ));
        }
        stack.extend(node.child_nodes());
    }
    rows.sort();
    rows.into_iter().map(|(_, cells)| cells).collect()
}

#[test]
fn rows_with_too_few_cells_get_a_padding_fix() {
    for (text, row) in [
        ("| a | b | c |\n| - | - | - |\n| 1 |\n", "| 1 |"),
        ("| a | b | c |\n| - | - | - |\n| 1 | 2\n", "| 1 | 2"),
        ("| a | b | c |\n| - | - | - |\n| 1 | 2 |\n", "| 1 | 2 |"),
        ("| a | b | c |\n| - | - | - |\n| 1 | 2 |  \n", "| 1 | 2 |  "),
        ("| a | b | c |\n| - | - | - |\n| 1 | 2 \n", "| 1 | 2 "),
        ("a | b | c\n--|--|--\n1 | 2\n", "1 | 2"),
        ("a | b | c\n--|--|--\n1 |\n", "1 |"),
        ("| a | b | c |\n| - | - | - |\n| 1 | 2 |", "| 1 | 2 |"),
        ("| a | b | c |\r\n| - | - | - |\r\n| 1 |\r\n", "| 1 |"),
        ("| 中 | b | c |\n| - | - | - |\n| 🙂 | é |\n", "| 🙂 | é |"),
        ("> | a | b | c |\n> | - | - | - |\n> | 1 |\n", "| 1 |"),
        ("- x\n  | a | b | c |\n  | - | - | - |\n  | 1 |\n", "| 1 |"),
    ] {
        let found = with_code(text, DiagnosticCode::Vmd104);
        assert_eq!(found.len(), 1, "{text:?}");
        assert_eq!(spanned(text, &found[0]), row, "{text:?}");
        assert_eq!(found[0].fixes.len(), 1);
        let fix = &found[0].fixes[0];
        assert_eq!(fix.kind, CodeActionKind::PadTableRow);
        assert!(fix.is_preferred);
        let fixed = apply(text, fix);
        assert_eq!(row_cells(&fixed), [3, 3], "{text:?} -> {fixed:?}");
        assert!(
            diags(&fixed)
                .iter()
                .all(|d| d.code != DiagnosticCode::Vmd104),
            "{fixed:?}"
        );
    }
}

#[test]
fn rows_with_too_many_cells_have_no_fix() {
    let text = "| a | b |\n| - | - |\n| 1 | 2 | 3 |\n";
    let found = with_code(text, DiagnosticCode::Vmd104);
    assert_eq!(found.len(), 1);
    assert_eq!(spanned(text, &found[0]), "| 1 | 2 | 3 |");
    assert!(found[0].fixes.is_empty());
    assert_eq!(
        found[0].args,
        [
            ("expected".to_owned(), "2".to_owned()),
            ("found".to_owned(), "3".to_owned())
        ]
    );
}

#[test]
fn only_the_deviating_rows_are_reported() {
    let text = "| a | b |\n| - | - |\n| 1 | 2 |\n| 3 |\n| 4 | 5 |\n| 6 | 7 | 8 |\n";
    let found = with_code(text, DiagnosticCode::Vmd104);
    assert_eq!(
        found.iter().map(|d| spanned(text, d)).collect::<Vec<_>>(),
        ["| 3 |", "| 6 | 7 | 8 |"]
    );
    assert!(with_code("| a | b |\n| - | - |\n| 1 | 2 |\n", DiagnosticCode::Vmd104).is_empty());
}

fn html_issues(text: &str) -> Vec<(String, String, String)> {
    with_code(text, DiagnosticCode::Vmd204)
        .iter()
        .map(|d| {
            (
                d.args[0].1.clone(),
                d.args[1].1.clone(),
                spanned(text, d).to_owned(),
            )
        })
        .collect()
}

#[test]
fn unsafe_html_in_inline_html() {
    let issues = html_issues("a <script>x</script> b <b onclick=\"f()\">c</b>\n");
    assert_eq!(
        issues,
        [
            ("forbidden_tag".into(), "script".into(), "<script>".into()),
            ("forbidden_tag".into(), "script".into(), "</script>".into()),
            (
                "event_handler_attribute".into(),
                "onclick".into(),
                "onclick=\"f()\"".into()
            ),
        ]
    );
    assert_eq!(
        html_issues("[x <a href=\"javascript:alert(1)\">y</a> z](/u)\n"),
        [(
            "unsafe_url".into(),
            "href".into(),
            "href=\"javascript:alert(1)\"".into()
        )]
    );
    assert!(html_issues("a <kbd>Ctrl</kbd> <br/> <img src=\"a.png\" alt=\"x\">\n").is_empty());
    assert!(html_issues("`<script>` and <https://x.y/a>\n").is_empty());
}

#[test]
fn unsafe_html_blocks_including_inside_containers() {
    let text = "<div onclick=\"x\">\n<iframe src=\"//e.x\"></iframe>\n</div>\n";
    assert_eq!(
        html_issues(text)
            .iter()
            .map(|(k, n, _)| (k.as_str(), n.as_str()))
            .collect::<Vec<_>>(),
        [
            ("event_handler_attribute", "onclick"),
            ("forbidden_tag", "iframe"),
            ("forbidden_tag", "iframe"),
        ]
    );
    // Container prefixes between the lines are not part of the HTML, and the
    // spans map back across them.
    let text = "> <div\n> onclick=\"x\"\n> style=\"background:url(a)\">\n";
    let found = with_code(text, DiagnosticCode::Vmd204);
    assert_eq!(found.len(), 2);
    assert_eq!(spanned(text, &found[0]), "onclick=\"x\"");
    assert_eq!(spanned(text, &found[1]), "style=\"background:url(a)\"");
    let text = "<div title=\"a\n> b\" onclick=1>\n";
    assert_eq!(html_issues(text).len(), 1, "a quoted value may span lines");
    let text = "> <a\n> href=\"jav\n> ascript:1\">x</a>\n";
    let found = with_code(text, DiagnosticCode::Vmd204);
    assert_eq!(found.len(), 1);
    assert_eq!(spanned(text, &found[0]), "href=\"jav\n> ascript:1\"");
}

#[test]
fn html_comments_and_allowed_html_are_quiet() {
    for text in [
        "<!-- a <script> comment -->\n",
        "<details>\n<summary>S</summary>\n\nbody\n</details>\n",
        "<table><tr><td style=\"color: red\">x</td></tr></table>\n",
        "<a href=\"https://x.y\">x</a> <a href=\"#frag\">y</a> <a href=\"rel/path\">z</a>\n",
    ] {
        assert!(
            with_code(text, DiagnosticCode::Vmd204).is_empty(),
            "{text:?}"
        );
    }
}
