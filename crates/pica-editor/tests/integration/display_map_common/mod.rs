//! Helpers shared by the `display_map*` integration tests.

// Tests assert with unwrap and expect on purpose; a failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
// Each test crate uses a different subset of the helpers.
#![allow(dead_code)]

use std::ops::Range;

use pica_buffer::{BufferOffset, Rope};
use pica_editor::{Fold, FoldKind, FoldSource, ProjectionPolicy, ViewportProjection};
use pica_markdown::{DialectFlags, SyntaxTree};

pub fn offsets(ranges: &[Range<usize>]) -> Vec<Range<BufferOffset>> {
    ranges
        .iter()
        .map(|r| BufferOffset::new(r.start)..BufferOffset::new(r.end))
        .collect()
}

pub fn parse(text: &str) -> (Rope, SyntaxTree) {
    let rope = Rope::from(text);
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
    (rope, tree)
}

/// Builds a live-WYSIWYG projection for `text` with the given reveal ranges.
pub fn live(text: &str, reveal: &[Range<usize>]) -> (Rope, ViewportProjection) {
    let (rope, tree) = parse(text);
    let map = ViewportProjection::new(
        &rope,
        &tree,
        ProjectionPolicy::LiveWysiwyg,
        &offsets(reveal),
        None,
    );
    (rope, map)
}

/// The display text: the buffer text with every fold replaced by
/// `display_len` `#` characters.
pub fn display_text(rope: &Rope, map: &ViewportProjection) -> String {
    let text = rope.to_string();
    let mut out = String::new();
    let mut at = 0;
    for fold in all_folds(rope.len(), map) {
        out.push_str(&text[at..fold.range.start.get()]);
        out.push_str(&"#".repeat(fold.display_len));
        at = fold.range.end.get();
    }
    out.push_str(&text[at..]);
    out
}

pub fn all_folds(len: usize, map: &impl FoldSource) -> Vec<Fold> {
    map.folds_in(&(BufferOffset::ZERO..BufferOffset::new(len)))
        .collect()
}

/// The display text of `text` with nothing revealed.
pub fn shown(text: &str) -> String {
    let (rope, map) = live(text, &[]);
    display_text(&rope, &map)
}

pub fn fold_kinds(len: usize, map: &impl FoldSource) -> Vec<FoldKind> {
    all_folds(len, map).into_iter().map(|f| f.kind).collect()
}

/// Asserts that `a` and `b` agree on every fold and `fold_at` query across a
/// buffer of `len` bytes.
pub fn assert_same_behaviour(a: &ViewportProjection, b: &ViewportProjection, len: usize) {
    assert_eq!(a.policy(), b.policy());
    assert_eq!(all_folds(len, a), all_folds(len, b));
    for o in 0..=len {
        let at = BufferOffset::new(o);
        assert_eq!(a.fold_at(at), b.fold_at(at), "fold_at {o}");
    }
}
