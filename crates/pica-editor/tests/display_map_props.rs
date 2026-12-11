//! Property tests over random Markdown-ish documents and reveal sets.

// Tests assert with unwrap and expect on purpose; a failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod display_map_common;

use std::ops::Range;

use display_map_common::{all_folds, live};
use pica_buffer::{BufferOffset, Rope};
use pica_editor::{Direction, FoldSource, ViewportProjection, caret_step};
use proptest::prelude::*;

const FRAGMENTS: &[&str] = &[
    "# ",
    "## ",
    " ##",
    "> ",
    "- ",
    "1. ",
    "- [ ] ",
    "  ",
    "```\n",
    "```rs\n",
    "~~~\n",
    "**",
    "*",
    "_",
    "~~",
    "`",
    "``",
    "^",
    "[",
    "](u)",
    "](u \"t\")",
    "]",
    "![",
    "[r][x]",
    "\\*",
    "\\",
    "\n",
    "\r\n",
    "\n\n",
    "你好",
    "😀",
    "é",
    "\u{301}",
    "\u{200d}",
    "👨\u{200d}👩",
    "text ",
    "word",
    " ",
    "[x]: /u\n",
    "|a|b|\n|-|-|\n",
    "$$\n",
    "---\n",
    "<b>",
    "&amp;",
];

fn document() -> impl Strategy<Value = String> {
    prop::collection::vec(prop::sample::select(FRAGMENTS), 0..40).prop_map(|parts| parts.concat())
}

/// Random reveal ranges as fractions of the document, snapped to boundaries.
fn reveal_for(text: &str, picks: &[(u16, u16)]) -> Vec<Range<usize>> {
    let snap = |fraction: u16| {
        let mut at = text.len() * usize::from(fraction) / 1000;
        while !text.is_char_boundary(at) {
            at -= 1;
        }
        at
    };
    picks
        .iter()
        .map(|&(a, b)| {
            let (a, b) = (snap(a), snap(b));
            a.min(b)..a.max(b)
        })
        .collect()
}

fn reveal_strategy() -> impl Strategy<Value = Vec<(u16, u16)>> {
    prop::collection::vec((0..=1000u16, 0..=1000u16), 0..4)
}

fn boundaries(text: &str) -> Vec<usize> {
    (0..=text.len())
        .filter(|&o| text.is_char_boundary(o))
        .collect()
}

fn check_invariants(text: &str, map: &ViewportProjection) {
    let rope = Rope::from(text);
    let folds = all_folds(text.len(), map);

    // Sorted, non-overlapping, on character and grapheme boundaries, never
    // splitting a `\r\n`.
    let mut end = 0;
    for fold in &folds {
        let (s, e) = (fold.range.start.get(), fold.range.end.get());
        assert!(s < e && s >= end && e <= text.len(), "{folds:?}");
        assert!(text.is_char_boundary(s) && text.is_char_boundary(e));
        // Both ends are grapheme cluster boundaries, so a fold never cuts a
        // delimiter from the combining mark that follows it.
        for edge in [s, e] {
            let boundary = rope.is_grapheme_boundary(BufferOffset::new(edge));
            assert!(boundary, "fold edge {edge} splits a cluster in {text:?}");
        }
        for edge in [s, e] {
            let split = edge > 0
                && edge < text.len()
                && text.as_bytes()[edge - 1] == b'\r'
                && text.as_bytes()[edge] == b'\n';
            assert!(!split, "fold edge {edge} splits CRLF in {text:?}");
        }
        end = e;
    }

    // `fold_at` agrees with the full fold list at every character boundary.
    for &o in &boundaries(text) {
        let at = BufferOffset::new(o);
        let expected = folds
            .iter()
            .find(|f| f.range.start <= at && at < f.range.end)
            .cloned();
        assert_eq!(map.fold_at(at), expected, "fold_at({o}) in {text:?}");
    }
}

fn check_caret_steps(rope: &Rope, map: &ViewportProjection) {
    let len = rope.len();
    let inside = |at: BufferOffset| map.fold_at(at).is_some_and(|f| f.range.start < at);
    let mut at = BufferOffset::ZERO;
    let mut steps = 0;
    while at.get() < len {
        let next = caret_step(rope, map, at, Direction::Right);
        assert!(next > at && !inside(next));
        at = next;
        steps += 1;
        assert!(steps <= len, "right steps did not terminate");
    }
    let mut steps = 0;
    while at > BufferOffset::ZERO {
        let next = caret_step(rope, map, at, Direction::Left);
        assert!(next < at && !inside(next));
        at = next;
        steps += 1;
        assert!(steps <= len, "left steps did not terminate");
    }
}

#[test]
fn generator_exercises_folds_often() {
    use proptest::strategy::ValueTree;
    use proptest::test_runner::TestRunner;
    let mut runner = TestRunner::deterministic();
    let strategy = document();
    let mut folded = 0;
    for _ in 0..300 {
        let text = strategy.new_tree(&mut runner).unwrap().current();
        let (rope, map) = live(&text, &[]);
        if !all_folds(rope.len(), &map).is_empty() {
            folded += 1;
        }
    }
    assert!(folded >= 100, "only {folded} of 300 documents had folds");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(400))]

    #[test]
    fn mapping_invariants(text in document(), picks in reveal_strategy()) {
        let reveal = reveal_for(&text, &picks);
        let (_, map) = live(&text, &reveal);
        check_invariants(&text, &map);
    }

    #[test]
    fn caret_steps_terminate_outside_folds(text in document(), picks in reveal_strategy()) {
        let reveal = reveal_for(&text, &picks);
        let (rope, map) = live(&text, &reveal);
        check_caret_steps(&rope, &map);
    }

    #[test]
    fn revealed_syntax_stays_visible(text in document(), picks in reveal_strategy()) {
        // Revealing everything leaves only container markers folded: block
        // markers that are not heading markers.
        let (rope, map) = live(&text, &[0..0, 0..text.len()]);
        for fold in all_folds(rope.len(), &map) {
            prop_assert_eq!(fold.kind, pica_editor::FoldKind::BlockMarker);
            let source = &text[fold.range.start.get()..fold.range.end.get()];
            prop_assert!(!source.trim_start().starts_with('#'), "{source:?}");
        }
        // Folds only ever shrink when more is revealed.
        let reveal = reveal_for(&text, &picks);
        let (_, some) = live(&text, &reveal);
        let (_, none) = live(&text, &[]);
        let some_folds = all_folds(text.len(), &some);
        let none_folds = all_folds(text.len(), &none);
        prop_assert!(some_folds.len() <= none_folds.len());
        let some_hidden: usize = some_folds
            .iter()
            .map(|f| f.range.end.get() - f.range.start.get())
            .sum();
        let none_hidden: usize = none_folds
            .iter()
            .map(|f| f.range.end.get() - f.range.start.get())
            .sum();
        prop_assert!(some_hidden <= none_hidden);
    }
}
