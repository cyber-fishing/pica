//! Helpers shared by the `display_map*` integration tests.

// Tests assert with unwrap and expect on purpose; a failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
// Each test crate uses a different subset of the helpers.
#![allow(dead_code)]

use std::ops::Range;

use pica_buffer::{BufferOffset, Rope};
use pica_editor::{DisplayMap, Fold, FoldKind, ProjectionPolicy};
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
