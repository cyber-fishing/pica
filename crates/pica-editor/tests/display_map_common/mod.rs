//! Helpers shared by the `display_map*` integration tests.

// Tests assert with unwrap and expect on purpose; a failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
// Each test crate uses a different subset of the helpers.
#![allow(dead_code)]

use std::ops::Range;

use pica_buffer::{Bias, BufferOffset, Rope};
use pica_editor::{DisplayMap, DisplayOffset, Fold, FoldKind, ProjectionPolicy};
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

/// Builds a live-WYSIWYG map for `text` with the given reveal ranges.
pub fn live(text: &str, reveal: &[Range<usize>]) -> (Rope, DisplayMap) {
    let (rope, tree) = parse(text);
    let map = DisplayMap::build(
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
pub fn display_text(rope: &Rope, map: &DisplayMap) -> String {
    let text = rope.to_string();
    let mut out = String::new();
    let mut at = 0;
    for fold in all_folds(map) {
        out.push_str(&text[at..fold.range.start.get()]);
        out.push_str(&"#".repeat(fold.display_len));
        at = fold.range.end.get();
    }
    out.push_str(&text[at..]);
    out
}

pub fn all_folds(map: &DisplayMap) -> Vec<Fold> {
    map.folds_in(&(BufferOffset::ZERO..BufferOffset::new(map.buffer_len())))
        .collect()
}

/// The display text of `text` with nothing revealed.
pub fn shown(text: &str) -> String {
    let (rope, map) = live(text, &[]);
    display_text(&rope, &map)
}

pub fn fold_kinds(map: &DisplayMap) -> Vec<FoldKind> {
    all_folds(map).into_iter().map(|f| f.kind).collect()
}

/// Asserts that `a` and `b` agree on every size, fold and coordinate mapping
/// (both biases) of a buffer of `len` bytes.
pub fn assert_same_behaviour(a: &DisplayMap, b: &DisplayMap, len: usize) {
    assert_eq!(
        (a.buffer_len(), a.display_len(), a.fold_count()),
        (b.buffer_len(), b.display_len(), b.fold_count())
    );
    assert_eq!(all_folds(a), all_folds(b));
    for o in 0..=len {
        for bias in [Bias::Left, Bias::Right] {
            let at = BufferOffset::new(o);
            assert_eq!(
                a.to_display(at, bias),
                b.to_display(at, bias),
                "display {o}"
            );
            assert_eq!(a.fold_at(at), b.fold_at(at), "fold_at {o}");
        }
    }
    for d in 0..=a.display_len() {
        for bias in [Bias::Left, Bias::Right] {
            let at = DisplayOffset::new(d);
            assert_eq!(a.to_buffer(at, bias), b.to_buffer(at, bias), "buffer {d}");
        }
    }
}
