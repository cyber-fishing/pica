//! Identity- and epoch-aware diagnostic cache regressions.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod diagnostics_support;

use diagnostics_support::apply;
use pica_buffer::{BufferOffset, TextEdit};
use pica_markdown::{DiagnosticCode, DialectFlags, InputEdit, SyntaxTree, diagnostics};

fn replace(
    tree: &SyntaxTree,
    old: &str,
    range: std::ops::Range<usize>,
    text: &str,
) -> (SyntaxTree, String) {
    let new = format!("{}{text}{}", &old[..range.start], &old[range.end..]);
    let edit = InputEdit::covering(&[TextEdit::replace(
        BufferOffset::new(range.start)..BufferOffset::new(range.end),
        text,
    )])
    .unwrap();
    (tree.reparse(new.as_str(), edit), new)
}

#[test]
fn untouched_blocks_hit_and_all_cached_coordinates_are_rebased() {
    let source = "first paragraph\n\nUse `代码🙂 here\n";
    let tree = SyntaxTree::parse(source, DialectFlags::pica());
    let before = diagnostics(&tree, source);
    let initial = tree.diagnostic_cache_stats();
    assert_eq!(initial.misses, tree.top_level_count() as u64);
    assert!(initial.bytes > 0);
    assert!(initial.bytes <= (64 + 16) * 1024 * 1024);
    assert_eq!(diagnostics(&tree, source), before);
    assert_eq!(
        tree.diagnostic_cache_stats().entries,
        tree.top_level_count()
    );

    let (after, source) = replace(&tree, source, 0..0, "前缀🙂 ");
    assert_eq!(after.reference_epoch(), tree.reference_epoch());
    let set = diagnostics(&after, &source);
    let diagnostic = set
        .iter()
        .find(|item| item.code == DiagnosticCode::Vmd003)
        .unwrap();
    assert_eq!(
        &source[diagnostic.span.start.get()..diagnostic.span.end.get()],
        "`"
    );
    let fixed = apply(&source, &diagnostic.fixes[0]);
    let reparsed = SyntaxTree::parse(fixed.as_str(), DialectFlags::pica());
    assert!(
        !diagnostics(&reparsed, &fixed)
            .iter()
            .any(|d| d.code == DiagnosticCode::Vmd003)
    );
    assert!(after.diagnostic_cache_stats().hits >= 1);
    assert_eq!(
        set,
        diagnostics(
            &SyntaxTree::parse(source.as_str(), DialectFlags::pica()),
            source.as_str()
        )
    );
}

#[test]
fn reference_changes_invalidate_untouched_blocks() {
    let source = "see [text][defined]\n\n[defined]: /one\n";
    let tree = SyntaxTree::parse(source, DialectFlags::pica());
    let before = diagnostics(&tree, source);
    assert!(!before.iter().any(|d| d.code == DiagnosticCode::Vmd101));
    let misses = tree.diagnostic_cache_stats().misses;
    let at = source.rfind("[defined]").unwrap();
    let (after, source) = replace(&tree, source, at + 1..at + 8, "renamed");
    assert_ne!(after.reference_epoch(), tree.reference_epoch());
    let set = diagnostics(&after, &source);
    assert!(set.iter().any(|d| d.code == DiagnosticCode::Vmd101));
    assert!(after.diagnostic_cache_stats().misses > misses);
    assert_eq!(
        set,
        diagnostics(
            &SyntaxTree::parse(source.as_str(), DialectFlags::pica()),
            source.as_str()
        )
    );
}

#[test]
fn a_document_larger_than_the_cache_keeps_its_complete_diagnostics() {
    let source = "Use `代码🙂 here\n";
    let tree = SyntaxTree::parse(source, DialectFlags::pica());
    assert!(!diagnostics(&tree, source).is_empty());
    assert!(tree.diagnostic_cache_stats().entries > 0);

    let paragraphs = "paragraph\n\n".repeat(33_000);
    let (large, source) = replace(&tree, source, 0..0, &paragraphs);
    assert!(large.top_level_count() > 65_536);
    let first = diagnostics(&large, source.as_str());
    let diagnostic = first
        .iter()
        .find(|item| item.code == DiagnosticCode::Vmd003)
        .unwrap();
    assert_eq!(
        &source[diagnostic.span.start.get()..diagnostic.span.end.get()],
        "`"
    );
    let stats = large.diagnostic_cache_stats();
    assert_eq!(stats.entries, 0, "the full scan bypasses the block cache");
    assert_eq!(diagnostics(&large, source.as_str()), first);
    assert_eq!(
        large.diagnostic_cache_stats(),
        stats,
        "the full result is cached"
    );
}
