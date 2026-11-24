//! Property tests for diagnostics: totality, well-formed positions, the
//! fix contract on random Markdown-ish documents, and independence from how
//! the text is stored.

// Tests may unwrap and panic freely.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
mod diagnostics_support;

use common::Chunked;
use diagnostics_support::{UNCLOSED, apply, apply_edits, diags};
use pica_buffer::{BufferOffset, InputEdit};
use pica_markdown::{
    CodeActionKind, DiagnosticSet, DialectFlags, LintConfig, NodeFlags, RedNode, SyntaxKind,
    SyntaxTree, diagnostics, diagnostics_with_lints, preferred_lint_edits,
};
use proptest::prelude::*;

const PREFIXES: &[&str] = &[
    "", "", "", "> ", "- ", "  ", ">   ", "1. ", "> - ", "    ", "   ",
];

const LINES: &[&str] = &[
    "```",
    "```rust",
    "~~~",
    "````",
    "$$",
    "---",
    "+++",
    "text",
    "",
    "",
    "[a][b]",
    "[a][]",
    "[c]",
    "[^f]",
    "[^f]: note",
    "[a]: /u",
    "[A]: /v",
    "<b onclick=1>",
    "<script>",
    "</script>",
    "<div style=\"x:y\">",
    "| a | b |",
    "| - | - |",
    "| 1 |",
    "| 1 | 2 | 3 |",
    "中文 🙂 e\u{301}",
    "**bold [x][y]**",
    "`code [p][q]`",
    "# Heading",
    "    code",
    "<!-- c -->",
];

fn document() -> impl Strategy<Value = String> {
    (
        prop::collection::vec((0..PREFIXES.len(), 0..LINES.len()), 1..14),
        prop::bool::ANY,
        prop::bool::ANY,
    )
        .prop_map(|(lines, crlf, final_eol)| {
            let eol = if crlf { "\r\n" } else { "\n" };
            let mut text = String::new();
            for (index, (prefix, line)) in lines.iter().enumerate() {
                text.push_str(PREFIXES[*prefix]);
                text.push_str(LINES[*line]);
                if index + 1 < lines.len() || final_eol {
                    text.push_str(eol);
                }
            }
            text
        })
}

fn check_positions(text: &str, set: &DiagnosticSet) {
    let on_boundary =
        |offset: BufferOffset| offset.get() <= text.len() && text.is_char_boundary(offset.get());
    let mut previous = None;
    for diagnostic in set {
        let key = (diagnostic.span.start, diagnostic.span.end, diagnostic.code);
        assert!(previous <= Some(key), "unsorted diagnostics for {text:?}");
        previous = Some(key);
        assert!(diagnostic.span.start <= diagnostic.span.end, "{text:?}");
        assert!(on_boundary(diagnostic.span.start) && on_boundary(diagnostic.span.end));
        assert!(
            on_boundary(diagnostic.owning_block.start) && on_boundary(diagnostic.owning_block.end)
        );
        assert!(
            diagnostic.owning_block.start <= diagnostic.span.start
                && diagnostic.span.end <= diagnostic.owning_block.end,
            "owning block does not contain the span for {text:?}: {diagnostic:?}"
        );
        for fix in &diagnostic.fixes {
            let mut cursor = BufferOffset::ZERO;
            for edit in &fix.edits {
                assert!(edit.range.start >= cursor, "edits overlap in {text:?}");
                assert!(edit.range.start <= edit.range.end);
                assert!(on_boundary(edit.range.start) && on_boundary(edit.range.end));
                cursor = edit.range.end;
            }
        }
    }
}

fn find_block(node: &RedNode, kind: SyntaxKind, opener_start: BufferOffset) -> Option<RedNode> {
    if node.kind() == kind
        && node.child_nodes().any(|child| {
            matches!(
                child.kind(),
                SyntaxKind::OpenFence | SyntaxKind::OpenMathFence
            ) && child.range().start == opener_start
        })
    {
        return Some(node.clone());
    }
    node.child_nodes()
        .find_map(|child| find_block(&child, kind, opener_start))
}

fn block_kind(code: &str) -> SyntaxKind {
    match code {
        "VMD001" => SyntaxKind::FencedCodeBlock,
        "VMD002" => SyntaxKind::MathBlock,
        _ => SyntaxKind::Frontmatter,
    }
}

fn case_count() -> u32 {
    std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|cases| cases.parse().ok())
        .unwrap_or(1024)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(case_count()))]

    #[test]
    fn positions_are_well_formed_and_deterministic(text in document()) {
        for dialect in [DialectFlags::pica(), DialectFlags::commonmark()] {
            let tree = SyntaxTree::parse(text.as_str(), dialect);
            let set = diagnostics(&tree, text.as_str());
            let linted = diagnostics_with_lints(&tree, text.as_str(), &LintConfig::default());
            check_positions(&text, &set);
            check_positions(&text, &linted);
            prop_assert_eq!(&set, &diagnostics(&tree, text.as_str()));
            prop_assert_eq!(
                &linted,
                &diagnostics_with_lints(&tree, text.as_str(), &LintConfig::default())
            );
            let chunked = Chunked::new(&text, 3);
            let tree = SyntaxTree::parse(&chunked, dialect);
            prop_assert_eq!(&set, &diagnostics(&tree, &chunked));
            prop_assert_eq!(
                &linted,
                &diagnostics_with_lints(&tree, &chunked, &LintConfig::default())
            );
        }
    }

    #[test]
    fn closing_fixes_close_the_block_they_belong_to(text in document()) {
        let set = diags(&text);
        for diagnostic in set.iter().filter(|d| UNCLOSED.contains(&d.code)) {
            let kind = block_kind(diagnostic.code.as_str());
            for fix in &diagnostic.fixes {
                let fixed = apply(&text, fix);
                let tree = SyntaxTree::parse(fixed.as_str(), DialectFlags::pica());
                let after = diagnostics(&tree, fixed.as_str());
                check_positions(&fixed, &after);
                match fix.kind {
                    CodeActionKind::CloseFenceAtBreak | CodeActionKind::CloseFenceAtEnd => {
                        let block = find_block(&tree.root(), kind, diagnostic.span.start)
                            .unwrap_or_else(|| panic!("block vanished: {text:?} -> {fixed:?}"));
                        prop_assert!(
                            !block.flags().contains(NodeFlags::MISSING_CLOSE),
                            "{:?} did not close: {:?} -> {:?}", fix.kind, text, fixed
                        );
                    }
                    // Removal can expose a fence that was swallowed before, so
                    // only the positions are checked here; the directed tests
                    // cover what it removes.
                    _ => {}
                }
            }
        }
    }

    #[test]
    fn lint_batch_fixes_preserve_incremental_equivalence(text in document()) {
        let before = SyntaxTree::parse(text.as_str(), DialectFlags::pica());
        let set = diagnostics_with_lints(&before, text.as_str(), &LintConfig::default());
        let edits = preferred_lint_edits(&set).expect("generated lint fixes are compatible");
        if edits.is_empty() {
            return Ok(());
        }
        let fixed = apply_edits(&text, &edits);
        let input = InputEdit::covering(&edits).expect("a nonempty lint fix has a hull");
        let incremental = before.reparse(fixed.as_str(), input);
        let full = SyntaxTree::parse(fixed.as_str(), DialectFlags::pica());
        prop_assert_eq!(incremental.green(), full.green());
        prop_assert_eq!(incremental.references(), full.references());
        prop_assert_eq!(
            diagnostics_with_lints(&incremental, fixed.as_str(), &LintConfig::default()),
            diagnostics_with_lints(&full, fixed.as_str(), &LintConfig::default())
        );
    }

    #[test]
    fn arbitrary_unicode_is_accepted(text in any::<String>()) {
        let tree = SyntaxTree::parse(text.as_str(), DialectFlags::pica());
        let set = diagnostics_with_lints(&tree, text.as_str(), &LintConfig::default());
        check_positions(&text, &set);
    }
}
