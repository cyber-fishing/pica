//! Property tests and stress cases for block presentation.

// Tests assert with unwrap and expect on purpose; a failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod presentation_common;

use std::ops::Range;

use pica_buffer::BufferOffset;
use pica_editor::{ProjectionPolicy, ViewportProjection, present_block};
use presentation_common::{check_same_shape, check_structure, check_tiling, parse};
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
    // A lone carriage return, a tab, a combining mark after a delimiter.
    "\r",
    "\t",
    "**a**\u{301}",
    // A quote marker without its space, a callout with a title.
    ">",
    "> [!TIP] Title\n",
    // A table with an escaped pipe.
    "|a\\|b|c|\n|-|-|\n|1|2|\n",
    // An empty item followed by a nested item, an empty quote line followed
    // by a nested quote.
    "- \n  - ",
    ">\n> > ",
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

/// 512 cases by default; `PROPTEST_CASES` overrides it.
fn config() -> ProptestConfig {
    let mut config = ProptestConfig::default();
    if std::env::var("PROPTEST_CASES").is_err() {
        config.cases = 512;
    }
    config
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn runs_tile_the_visible_text(text in document(), fractions in reveals(), raw in any::<bool>()) {
        let (rope, tree) = parse(&text);
        let reveal = reveal_ranges(&text, &fractions);
        let live = ViewportProjection::new(&rope, &tree, ProjectionPolicy::LiveWysiwyg, &reveal, None);
        let source = ViewportProjection::new(&rope, &tree, ProjectionPolicy::RawSource, &reveal, None);
        // The policy under test also picks which presentation is checked
        // first, so a failure names it.
        let maps = if raw { [&source, &live] } else { [&live, &source] };
        let mut end = BufferOffset::ZERO;
        for block in 0..tree.top_level_count() {
            let mut shapes = Vec::new();
            for map in maps {
                let presentation = present_block(&rope, &tree, map, block).unwrap();
                prop_assert_eq!(presentation.range.start, end);
                check_tiling(&rope, map, &presentation);
                check_structure(&rope, &presentation);
                prop_assert!(
                    presentation.leaves.is_empty()
                        || presentation.leaves.first().map(|l| l.range.start) == Some(presentation.range.start)
                );
                shapes.push(presentation);
            }
            end = shapes[0].range.end;
            check_same_shape(&shapes[0], &shapes[1]);
        }
        prop_assert!(present_block(&rope, &tree, maps[0], tree.top_level_count()).is_none());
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
            let map = ViewportProjection::new(&rope, &tree, policy, &[], None);
            for block in 0..tree.top_level_count() {
                let presentation = present_block(&rope, &tree, &map, block).unwrap();
                check_tiling(&rope, &map, &presentation);
                check_structure(&rope, &presentation);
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
