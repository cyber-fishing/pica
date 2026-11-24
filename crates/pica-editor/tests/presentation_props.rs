//! Property tests and stress cases for block presentation.

// Tests assert with unwrap and expect on purpose; a failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod presentation_common;

use std::ops::Range;

use pica_buffer::BufferOffset;
use pica_editor::{DisplayMap, ProjectionPolicy, present_block};
use presentation_common::{check_tiling, parse};
use proptest::prelude::*;

/// Markdown fragments that, glued together, hit most block and inline rules.
const FRAGMENTS: &[&str] = &[
    "# ",
    "## ",
    "> ",
    "> > ",
    "- ",
    "* ",
    "1. ",
    "5) ",
    "[ ] ",
    "[x] ",
    "  ",
    "    ",
    "**",
    "*",
    "_",
    "`",
    "``",
    "~~",
    "~",
    "^",
    "$",
    "$$\n",
    "```\n",
    "```rust\n",
    "~~~\n",
    "[",
    "]",
    "(",
    ")",
    "![",
    "](/u)",
    "](</p q>)",
    "][a]",
    "[a]: /u \"t\"\n",
    "[^1]",
    "[^1]: ",
    "[!NOTE] ",
    "\n",
    "\r\n",
    "\n\n",
    "  \n",
    "\\\n",
    "\\",
    "<b>",
    "<http://a.b>",
    "http://c.d",
    "|a|b|\n|-|-|\n",
    "---\n",
    "===\n",
    "+++\n",
    "中文",
    "😀",
    "é",
    " ",
    "a",
    "b c",
    "&amp;",
    "<div>\n",
    "\u{feff}",
];

fn document() -> impl Strategy<Value = String> {
    prop::collection::vec(prop::sample::select(FRAGMENTS), 0..40).prop_map(|parts| parts.concat())
}

/// Reveal ranges as fractions of the text, snapped to character boundaries.
fn reveals() -> impl Strategy<Value = Vec<(u16, u16)>> {
    prop::collection::vec((0..=1000_u16, 0..=1000_u16), 0..4)
}

fn snap(text: &str, fraction: u16) -> usize {
    let mut at = text.len() * usize::from(fraction) / 1000;
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

fn reveal_ranges(text: &str, fractions: &[(u16, u16)]) -> Vec<Range<BufferOffset>> {
    fractions
        .iter()
        .map(|&(a, b)| {
            let (a, b) = (snap(text, a), snap(text, b));
            BufferOffset::new(a.min(b))..BufferOffset::new(a.max(b))
        })
        .collect()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn runs_tile_the_visible_text(text in document(), fractions in reveals(), raw in any::<bool>()) {
        let (rope, tree) = parse(&text);
        let policy = if raw { ProjectionPolicy::RawSource } else { ProjectionPolicy::LiveWysiwyg };
        let map = DisplayMap::build(&rope, &tree, policy, &reveal_ranges(&text, &fractions), None);
        let mut end = BufferOffset::ZERO;
        for block in 0..tree.top_level_count() {
            let presentation = present_block(&rope, &tree, &map, block).unwrap();
            prop_assert_eq!(presentation.range.start, end);
            end = presentation.range.end;
            check_tiling(&rope, &map, &presentation);
            prop_assert!(
                presentation.leaves.is_empty()
                    || presentation.leaves.first().map(|l| l.range.start) == Some(presentation.range.start)
            );
        }
        prop_assert!(present_block(&rope, &tree, &map, tree.top_level_count()).is_none());
    }
}

/// Nesting that would overflow a recursive implementation.
#[test]
fn deep_nesting_does_not_overflow_the_stack() {
    let depth = 400;
    let documents = [
        format!("{}a\n", "> ".repeat(depth)),
        format!("{}a\n", "- ".repeat(depth)),
        format!("{}a{}\n", "*b ".repeat(depth), "*".repeat(depth)),
        format!("{}a{}\n", "[".repeat(depth), "]".repeat(depth)),
        format!("{}a{}\n", "**a_ ".repeat(depth), " _a**".repeat(depth)),
    ];
    for (index, text) in documents.iter().enumerate() {
        let (rope, tree) = parse(text);
        for policy in [ProjectionPolicy::LiveWysiwyg, ProjectionPolicy::RawSource] {
            let map = DisplayMap::build(&rope, &tree, policy, &[], None);
            for block in 0..tree.top_level_count() {
                let presentation = present_block(&rope, &tree, &map, block).unwrap();
                check_tiling(&rope, &map, &presentation);
                if index < 2 {
                    // The parser caps container nesting; what it keeps must
                    // all show up in the leaf.
                    let deepest = presentation.leaves.iter().map(|l| l.containers.len()).max();
                    assert!(deepest >= Some(32), "containers lost: {deepest:?}");
                }
            }
        }
    }
}
