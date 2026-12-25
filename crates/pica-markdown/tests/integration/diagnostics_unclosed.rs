//! VMD001, VMD002 and VMD005: unclosed fences, their single diagnostic and
//! the three fixes, checked by reparsing the fixed text.

// Tests may unwrap and panic freely.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::diagnostics_support::{
    UNCLOSED, apply, assert_closes, codes, diags, only_fix, spanned, with_code,
};
use pica_markdown::{
    CodeActionKind, DiagnosticCode, DiagnosticSeverity, DialectFlags, RedNode, SyntaxKind,
    SyntaxTree,
};

/// How each container shape starts a block and continues it.
const CONTAINERS: &[(&str, &str)] = &[
    ("", ""),
    ("> ", "> "),
    ("- ", "  "),
    ("* ", "  "),
    ("1. ", "   "),
    ("> - ", ">   "),
    ("- > ", "  > "),
    ("> > ", "> > "),
    ("- - ", "    "),
    ("> 1. > ", ">    > "),
];

const EOLS: &[&str] = &["\n", "\r\n"];

fn doc(lead: &str, cont: &str, open: &str, body: &[&str], eol: &str, final_eol: bool) -> String {
    let mut text = format!("{lead}{open}{eol}");
    for (index, line) in body.iter().enumerate() {
        let blank = line.is_empty();
        let prefix = if blank { cont.trim_end() } else { cont };
        text.push_str(prefix);
        text.push_str(line);
        if index + 1 < body.len() || final_eol {
            text.push_str(eol);
        }
    }
    text
}

/// Checks one unclosed document: the single diagnostic, its fix list and
/// the reparse contract of every fix.
fn check(text: &str, code: DiagnosticCode, kind: SyntaxKind, has_break: bool) {
    let set = diags(text);
    assert_eq!(set.len(), 1, "one diagnostic expected in {text:?}: {set:?}");
    let diagnostic = &set.as_slice()[0];
    assert_eq!(diagnostic.code, code, "{text:?}");
    assert_eq!(diagnostic.severity, DiagnosticSeverity::Error);
    let kinds: Vec<CodeActionKind> = diagnostic.fixes.iter().map(|f| f.kind).collect();
    let preferred: Vec<CodeActionKind> = diagnostic
        .fixes
        .iter()
        .filter(|f| f.is_preferred)
        .map(|f| f.kind)
        .collect();
    if has_break {
        assert_eq!(
            kinds,
            [
                CodeActionKind::CloseFenceAtBreak,
                CodeActionKind::CloseFenceAtEnd,
                CodeActionKind::DisableOpeningFence
            ],
            "{text:?}"
        );
        assert_eq!(preferred, [CodeActionKind::CloseFenceAtBreak], "{text:?}");
    } else {
        assert_eq!(
            kinds,
            [
                CodeActionKind::CloseFenceAtEnd,
                CodeActionKind::DisableOpeningFence
            ],
            "{text:?}"
        );
        assert_eq!(preferred, [CodeActionKind::CloseFenceAtEnd], "{text:?}");
    }
    for fix in &diagnostic.fixes {
        match fix.kind {
            CodeActionKind::DisableOpeningFence => {
                let fixed = apply(text, fix);
                assert!(
                    diags(&fixed).iter().all(|d| !UNCLOSED.contains(&d.code)),
                    "fence still unclosed after removal: {text:?} -> {fixed:?}"
                );
            }
            _ => {
                assert_closes(text, fix, kind);
            }
        }
    }
}

#[test]
fn code_fences_in_every_container_and_line_ending() {
    let bodies: &[&[&str]] = &[
        &["code"],
        &["one", "two"],
        &["one", "", "two"],
        &["中文 🙂", "e\u{301}"],
        &["[a][b]", "<script>", "$x"],
    ];
    for &(lead, cont) in CONTAINERS {
        for open in [
            "```",
            "~~~",
            "````",
            "```rust",
            "~~~ info string",
            "```` js",
        ] {
            for body in bodies {
                for &eol in EOLS {
                    for final_eol in [true, false] {
                        let text = doc(lead, cont, open, body, eol, final_eol);
                        let has_break = body.iter().any(|l| l.is_empty());
                        check(
                            &text,
                            DiagnosticCode::Vmd001,
                            SyntaxKind::FencedCodeBlock,
                            has_break,
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn math_blocks_in_every_container() {
    for &(lead, cont) in CONTAINERS {
        for body in [&["x^2"][..], &["a", "", "b"], &["中文 🙂 \\alpha"]] {
            for &eol in EOLS {
                let text = doc(lead, cont, "$$", body, eol, true);
                let has_break = body.iter().any(|l| l.is_empty());
                check(
                    &text,
                    DiagnosticCode::Vmd002,
                    SyntaxKind::MathBlock,
                    has_break,
                );
            }
        }
    }
}

#[test]
fn frontmatter_yaml_and_toml() {
    for open in ["---", "+++"] {
        for body in [
            &["title: x"][..],
            &["title: x", "", "tags: []"],
            &["标题: 🙂"],
        ] {
            for &eol in EOLS {
                for final_eol in [true, false] {
                    let text = doc("", "", open, body, eol, final_eol);
                    let has_break = body.iter().any(|l| l.is_empty());
                    check(
                        &text,
                        DiagnosticCode::Vmd005,
                        SyntaxKind::Frontmatter,
                        has_break,
                    );
                }
            }
        }
    }
}

#[test]
fn unclosed_block_followed_by_text_outside_its_container() {
    for &(lead, cont) in CONTAINERS.iter().filter(|(lead, _)| !lead.is_empty()) {
        for sep in ["\n", "\n\n"] {
            let text = format!(
                "{}after\n",
                doc(lead, cont, "```", &["code"], "\n", true) + sep
            );
            let fix = only_fix(&text, CodeActionKind::CloseFenceAtEnd).unwrap();
            assert_closes(&text, &fix, SyntaxKind::FencedCodeBlock);
        }
    }
}

#[test]
fn the_inserted_fence_copies_the_opener() {
    let text = "  ````rust\n  code\n";
    let fix = only_fix(text, CodeActionKind::CloseFenceAtEnd).unwrap();
    assert_eq!(apply(text, &fix), "  ````rust\n  code\n  ````\n");
    let text = "~~~\r\na\r\n\r\nb\r\n";
    let fix = only_fix(text, CodeActionKind::CloseFenceAtBreak).unwrap();
    assert_eq!(apply(text, &fix), "~~~\r\na\r\n~~~\r\n\r\nb\r\n");
    let text = "> - ```\n>   a\n";
    let fix = only_fix(text, CodeActionKind::CloseFenceAtEnd).unwrap();
    assert_eq!(apply(text, &fix), "> - ```\n>   a\n>   ```\n");
    let text = "```";
    let fix = only_fix(text, CodeActionKind::CloseFenceAtEnd).unwrap();
    assert_eq!(apply(text, &fix), "```\n```");
    let text = "$$\nx";
    let fix = only_fix(text, CodeActionKind::CloseFenceAtEnd).unwrap();
    assert_eq!(apply(text, &fix), "$$\nx\n$$");
    let text = "- ```\r\n  a";
    let fix = only_fix(text, CodeActionKind::CloseFenceAtEnd).unwrap();
    assert_eq!(apply(text, &fix), "- ```\r\n  a\r\n  ```");
    // Unclosed `\[` math block must close with `\]`, never `\[` (#621).
    let bracket_end = "text\n\n\\[\nx^2 + 1\n";
    let fix = only_fix(bracket_end, CodeActionKind::CloseFenceAtEnd).unwrap();
    let fixed_end = apply(bracket_end, &fix);
    assert_eq!(fixed_end, "text\n\n\\[\nx^2 + 1\n\\]\n");
    assert!(
        with_code(&fixed_end, DiagnosticCode::Vmd002).is_empty(),
        "VMD002 persisted after closing \\[ at end: {fixed_end:?}"
    );
    let bracket_break = "\\[\nx^2 + 1\n\nafter\n";
    let fix = only_fix(bracket_break, CodeActionKind::CloseFenceAtBreak).unwrap();
    let fixed_break = apply(bracket_break, &fix);
    assert_eq!(fixed_break, "\\[\nx^2 + 1\n\\]\n\nafter\n");
    assert!(
        with_code(&fixed_break, DiagnosticCode::Vmd002).is_empty(),
        "VMD002 persisted after closing \\[ at break: {fixed_break:?}"
    );
}

#[test]
fn removing_the_fence_keeps_container_markers() {
    // A fence that shares its line with a marker is escaped, not deleted:
    // a marker-only line could turn into something else.
    let text = "> ```rust\n> a\n";
    let fix = only_fix(text, CodeActionKind::DisableOpeningFence).unwrap();
    assert_eq!(apply(text, &fix), "> \\```rust\n> a\n");
    let text = "intro\n\n```js\ncode\n";
    let fix = only_fix(text, CodeActionKind::DisableOpeningFence).unwrap();
    assert_eq!(apply(text, &fix), "intro\n\ncode\n");
    let text = "- a\n  ```\n  b\n";
    let fix = only_fix(text, CodeActionKind::DisableOpeningFence).unwrap();
    assert_eq!(apply(text, &fix), "- a\n  b\n");
}

#[test]
fn the_diagnostic_describes_the_opening_fence() {
    let text = "intro\n\n````rust\ncode\n";
    let found = with_code(text, DiagnosticCode::Vmd001);
    assert_eq!(found.len(), 1);
    assert_eq!(spanned(text, &found[0]), "````");
    assert_eq!(found[0].args, [("fence".to_owned(), "````".to_owned())]);
    assert_eq!(
        &text[found[0].owning_block.start.get()..found[0].owning_block.end.get()],
        "````rust\ncode\n"
    );
}

#[test]
fn one_diagnostic_for_an_unclosed_fence_followed_by_many_lines() {
    let mut text = String::from("```\n");
    for line in 0..200 {
        text.push_str(&format!(
            "[a][b] [^n] <script> | x | y |\n| - | - |\nline {line}\n"
        ));
    }
    assert_eq!(codes(&text), ["VMD001"]);
    let mut text = String::from("$$\n");
    for line in 0..200 {
        text.push_str(&format!("[a][b] <b onclick=1> line {line}\n"));
    }
    assert_eq!(codes(&text), ["VMD002"]);
    let mut text = String::from("---\n");
    for line in 0..200 {
        text.push_str(&format!("key_{line}: [a][b] <b onclick=1>\n"));
    }
    assert_eq!(codes(&text), ["VMD005"]);
    // Non-YAML Markdown body lines after an unclosed leading `---` are NOT
    // swallowed: VMD005 still flags line 1 while body blocks parse normally.
    assert_eq!(codes("---\n# Heading\n\nParagraph text.\n"), ["VMD005"]);
}

#[test]
fn nothing_is_derived_from_the_swallowed_lines() {
    assert_eq!(
        codes("```\n[a][b] [^x] <b onclick=1>\n[d]: /x\n[d]: /y\n"),
        ["VMD001"]
    );
    assert_eq!(codes("> ```\n> <script>x</script>\n"), ["VMD001"]);
}

#[test]
fn closed_blocks_are_quiet() {
    for text in [
        "```\ncode\n```\n",
        "~~~rust\ncode\n~~~",
        "````\n```\n````\n",
        "$$\nx\n$$\n",
        "---\ntitle: x\n---\n\nbody\n",
        "> ```\n> a\n> ```\n",
        "- ```\n  a\n  ```\n",
        "Costs $100 and $200.\n",
        "an unmatched * star and _ underscore\n",
        "a --- b\n",
        "```\n```\n",
    ] {
        assert_eq!(codes(text), Vec::<&str>::new(), "{text:?}");
    }
}

#[test]
fn the_result_is_sorted_and_serialises() {
    let text = "```\ncode\n";
    let set = diags(text);
    let value = serde_json::to_value(&set).unwrap();
    assert_eq!(value[0]["code"], "VMD001");
    assert_eq!(value[0]["severity"], "error");
    assert_eq!(value[0]["fixes"][0]["kind"], "close_fence_at_end");
    let text = "```\ncode\n\nmore\n";
    let value = serde_json::to_value(diags(text)).unwrap();
    assert_eq!(value[0]["fixes"][0]["kind"], "close_fence_at_break");
    assert_eq!(value[0]["fixes"][0]["is_preferred"], true);
    assert_eq!(value[0]["span"]["start"], 0);
}

/// The nodes above a line: `(kind, start, end)` of those that end before it
/// and `(kind, start)` of those that start before it.
type Above = (Vec<(SyntaxKind, usize, usize)>, Vec<(SyntaxKind, usize)>);

/// Every node that ends before `line_start` as `(kind, range)`, and every
/// node that starts before it as `(kind, start)`.
fn structure_above(text: &str, line_start: usize) -> Above {
    fn walk(
        node: &RedNode,
        line_start: usize,
        ended: &mut Vec<(SyntaxKind, usize, usize)>,
        started: &mut Vec<(SyntaxKind, usize)>,
    ) {
        let range = node.range();
        let (start, end) = (range.start.get(), range.end.get());
        if end <= line_start {
            ended.push((node.kind(), start, end));
        }
        if start < line_start {
            started.push((node.kind(), start));
        }
        for child in node.child_nodes() {
            walk(&child, line_start, ended, started);
        }
    }
    let tree = SyntaxTree::parse(text, DialectFlags::pica());
    let (mut ended, mut started) = (Vec::new(), Vec::new());
    walk(&tree.root(), line_start, &mut ended, &mut started);
    (ended, started)
}

#[test]
fn escaping_the_fence_keeps_the_structure_above_it() {
    for (text, fence) in [
        ("- a\n  - ```\n    x\n", "```"),
        ("- a\n  - ```rust\n    x\n\n    y\n", "```"),
        ("> a\n> > ```\n> > x\n", "```"),
        ("1. a\n   1. ~~~\n      x\n", "~~~"),
        ("- a\r\n  - ```\r\n    x\r\n", "```"),
        ("- a\n  - $$\n    x\n", "$$"),
        ("- 中文\n  - ```\n    x\n", "```"),
        ("> - a\n> - ```\n>   x\n", "```"),
    ] {
        let at = text.find(fence).unwrap();
        let line_start = text[..at].rfind('\n').map_or(0, |index| index + 1);
        let fix = only_fix(text, CodeActionKind::DisableOpeningFence).unwrap();
        let fixed = apply(text, &fix);
        assert_eq!(
            fixed,
            format!("{}\\{}", &text[..at], &text[at..]),
            "{text:?}"
        );
        assert_eq!(
            structure_above(text, line_start),
            structure_above(&fixed, line_start),
            "{text:?} -> {fixed:?}"
        );
        assert!(
            diags(&fixed).iter().all(|d| !UNCLOSED.contains(&d.code)),
            "{fixed:?}"
        );
    }
}

#[test]
fn an_opener_alone_on_its_line_is_still_deleted() {
    for (text, expected) in [
        ("- a\n  ```\n  b\n", "- a\n  b\n"),
        ("> a\n> ```\n> b\n", "> a\n> b\n"),
        ("a\n\n  ~~~~ x\nb\n", "a\n\nb\n"),
    ] {
        let fix = only_fix(text, CodeActionKind::DisableOpeningFence).unwrap();
        assert_eq!(apply(text, &fix), expected, "{text:?}");
    }
}
