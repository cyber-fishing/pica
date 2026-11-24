//! Property tests over random Markdown-ish documents and reveal sets.

// Tests assert with unwrap and expect on purpose; a failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod display_map_common;

use std::ops::Range;

use display_map_common::{all_folds, live};
use pica_buffer::{Bias, BufferOffset, Rope};
use pica_editor::{Direction, DisplayMap, DisplayOffset, caret_step};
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

fn check_invariants(text: &str, map: &DisplayMap) {
    let rope = Rope::from(text);
    let folds = all_folds(map);
    assert_eq!(folds.len(), map.fold_count());

    // (d) sorted, non-overlapping, on character boundaries, never splitting
    // a `\r\n`.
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

    // (c) the display length follows from the folds.
    let removed: usize = folds
        .iter()
        .map(|f| f.range.end.get() - f.range.start.get())
        .sum();
    let added: usize = folds.iter().map(|f| f.display_len).sum();
    assert_eq!(map.display_len(), text.len() - removed + added);

    let hidden_edges: Vec<usize> = folds
        .iter()
        .filter(|f| f.display_len == 0)
        .flat_map(|f| [f.range.start.get(), f.range.end.get()])
        .collect();
    for bias in [Bias::Left, Bias::Right] {
        let mut last = 0;
        for &o in &boundaries(text) {
            let at = BufferOffset::new(o);
            let display = map.to_display(at, bias);
            // (b) monotonic.
            assert!(display.get() >= last, "not monotonic at {o}");
            last = display.get();
            // (a) round trip outside folds. The edges of a hidden fold share
            // a display offset with the fold itself, so only those may land
            // on the other edge.
            let inside = folds.iter().any(|f| f.range.start < at && at < f.range.end);
            let back = map.to_buffer(display, bias);
            if !inside && !hidden_edges.contains(&o) {
                assert_eq!(back, at, "round trip of {o} ({bias:?}) in {text:?}");
            }
            // The display offset always maps back to the same display offset.
            assert_eq!(map.to_display(back, bias), display);
        }
    }
}

fn check_caret_steps(rope: &Rope, map: &DisplayMap) {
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
        if live(&text, &[]).1.fold_count() > 0 {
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
        let (_, map) = live(&text, &[0..0, 0..text.len()]);
        for fold in all_folds(&map) {
            prop_assert_eq!(fold.kind, pica_editor::FoldKind::BlockMarker);
            let source = &text[fold.range.start.get()..fold.range.end.get()];
            prop_assert!(!source.trim_start().starts_with('#'), "{source:?}");
        }
        // Folds only ever shrink when more is revealed.
        let reveal = reveal_for(&text, &picks);
        let (_, some) = live(&text, &reveal);
        let (_, none) = live(&text, &[]);
        prop_assert!(some.fold_count() <= none.fold_count());
        prop_assert!(some.display_len() >= none.display_len());
    }

    #[test]
    fn from_folds_agrees_with_a_naive_model(
        len in 1..60usize,
        cuts in prop::collection::vec((0..60usize, 1..6usize, 0..4usize), 0..8),
    ) {
        // Turn random cuts into sorted, non-overlapping folds.
        let mut folds: Vec<(usize, usize, usize)> = Vec::new();
        let mut at = 0;
        for (gap, width, display) in cuts {
            let start = at + gap % 8;
            let end = start + width;
            if end > len { break; }
            folds.push((start, end, display));
            at = end;
        }
        let map = DisplayMap::from_folds(
            len,
            folds.iter().map(|&(s, e, d)| pica_editor::Fold {
                range: BufferOffset::new(s)..BufferOffset::new(e),
                display_len: d,
                kind: pica_editor::FoldKind::Escape,
            }).collect(),
        ).unwrap();
        for o in 0..=len {
            let mut left = 0usize;
            let mut right = 0usize;
            let mut shift = 0isize;
            for &(s, e, d) in &folds {
                if o >= e { shift += d as isize - (e - s) as isize; }
            }
            let base = (o as isize + shift) as usize;
            left += base; right += base;
            for &(s, e, d) in &folds {
                if s < o && o < e {
                    // Undo the (not yet applied) shift of earlier folds only.
                    let before: isize = folds.iter().filter(|&&(_, e2, _)| e2 <= s)
                        .map(|&(s2, e2, d2)| d2 as isize - (e2 - s2) as isize).sum();
                    left = (s as isize + before) as usize;
                    right = left + d;
                }
            }
            prop_assert_eq!(map.to_display(BufferOffset::new(o), Bias::Left).get(), left);
            prop_assert_eq!(map.to_display(BufferOffset::new(o), Bias::Right).get(), right);
        }
        // Every display offset maps back into the buffer, monotonically.
        let mut last = 0;
        for d in 0..=map.display_len() {
            let b = map.to_buffer(DisplayOffset::new(d), Bias::Left).get();
            prop_assert!(b >= last && b <= len);
            last = b;
        }
    }
}
