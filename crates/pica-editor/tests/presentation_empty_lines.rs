//! Regression tests: container lines without a leaf of their own, and the
//! tiling check around lone `\r` characters.

// Tests assert with unwrap and expect on purpose; a failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod presentation_common;

use presentation_common::{Mode, build_map, check_tiling, parse, render_leaf};

/// Every leaf of `text` as `start..end containers | kind | runs`.
fn leaves(text: &str, mode: Mode<'_>) -> Vec<String> {
    let (rope, tree) = parse(text);
    let map = build_map(&rope, &tree, mode);
    let mut lines = Vec::new();
    for block in 0..tree.top_level_count() {
        let presentation = pica_editor::present_block(&rope, &tree, &map, block).unwrap();
        check_tiling(&rope, &map, &presentation);
        for leaf in &presentation.leaves {
            lines.push(format!(
                "{}..{} {}",
                leaf.range.start.get(),
                leaf.range.end.get(),
                render_leaf(&rope, leaf)
            ));
        }
    }
    lines
}

#[track_caller]
fn expect(text: &str, live: &[&str], raw: &[&str]) {
    assert_eq!(leaves(text, Mode::Live), live, "live: {text:?}");
    assert_eq!(leaves(text, Mode::Raw), raw, "raw: {text:?}");
}

#[test]
fn empty_item_before_a_nested_empty_item_keeps_its_own_leaf() {
    expect(
        "- \n  - \n",
        &["0..3 L:b^ | ContainerLine", "3..8 L:b L:b^ | ContainerLine"],
        &[
            "0..3 L:b^ | ContainerLine | SYNTAX:\"- \"",
            "3..8 L:b L:b^ | ContainerLine | SYNTAX:\"  - \"",
        ],
    );
    expect(
        "- \r\n  - \r\n",
        &[
            "0..4 L:b^ | ContainerLine",
            "4..10 L:b L:b^ | ContainerLine",
        ],
        &[
            "0..4 L:b^ | ContainerLine | SYNTAX:\"- \"",
            "4..10 L:b L:b^ | ContainerLine | SYNTAX:\"  - \"",
        ],
    );
}

#[test]
fn empty_item_before_a_nested_item_with_content() {
    expect(
        "- \n  - a\n",
        &[
            "0..3 L:b^ | ContainerLine",
            "3..9 L:b L:b^ | Paragraph | _:\"a\"",
        ],
        &[
            "0..3 L:b^ | ContainerLine | SYNTAX:\"- \"",
            "3..9 L:b L:b^ | Paragraph | SYNTAX:\"  - \" _:\"a\"",
        ],
    );
    expect(
        "- \r\n  - a\r\n",
        &[
            "0..4 L:b^ | ContainerLine",
            "4..11 L:b L:b^ | Paragraph | _:\"a\"",
        ],
        &[
            "0..4 L:b^ | ContainerLine | SYNTAX:\"- \"",
            "4..11 L:b L:b^ | Paragraph | SYNTAX:\"  - \" _:\"a\"",
        ],
    );
}

#[test]
fn item_whose_content_starts_on_the_next_line() {
    expect(
        "- \n  a\n",
        &[
            "0..3 L:b^ | ContainerLine",
            "3..7 L:b | Paragraph | _:\"a\"",
        ],
        &[
            "0..3 L:b^ | ContainerLine | SYNTAX:\"- \"",
            "3..7 L:b | Paragraph | SYNTAX:\"  \" _:\"a\"",
        ],
    );
}

#[test]
fn empty_quote_line_before_a_nested_empty_quote() {
    expect(
        ">\n> > \nx\n",
        &[
            "0..2 Q | ContainerLine",
            "2..7 Q Q | ContainerLine",
            "7..9 - | Paragraph | _:\"x\"",
        ],
        &[
            "0..2 Q | ContainerLine | SYNTAX:\">\"",
            "2..7 Q Q | ContainerLine | SYNTAX:\"> > \"",
            "7..9 - | Paragraph | _:\"x\"",
        ],
    );
    expect(
        ">\r\n> > \r\nx\r\n",
        &[
            "0..3 Q | ContainerLine",
            "3..9 Q Q | ContainerLine",
            "9..12 - | Paragraph | _:\"x\"",
        ],
        &[
            "0..3 Q | ContainerLine | SYNTAX:\">\"",
            "3..9 Q Q | ContainerLine | SYNTAX:\"> > \"",
            "9..12 - | Paragraph | _:\"x\"",
        ],
    );
}

#[test]
fn ordered_item_with_an_empty_nested_quote() {
    expect(
        "1. \n   > \n   x\n",
        &[
            "0..4 L:o1^ | ContainerLine",
            "4..10 L:o1 Q | ContainerLine",
            "10..15 L:o1 | Paragraph | _:\"x\"",
        ],
        &[
            "0..4 L:o1^ | ContainerLine | SYNTAX:\"1. \"",
            "4..10 L:o1 Q | ContainerLine | SYNTAX:\"   > \"",
            "10..15 L:o1 | Paragraph | SYNTAX:\"   \" _:\"x\"",
        ],
    );
}

#[test]
fn lone_carriage_returns_around_folded_bytes_tile() {
    // A lone `\r`, a folded space and a `\n` are two line endings; only the
    // last visible one is dropped from the runs.
    expect(
        "- a\r\r \n",
        &[
            "0..4 L:b^ | Paragraph | _:\"a\"",
            "4..7 L:b | Blank | _:\"\\r\"",
        ],
        &[
            "0..4 L:b^ | Paragraph | SYNTAX:\"- \" _:\"a\"",
            "4..7 L:b | Blank | _:\"\\r\" SYNTAX:\" \"",
        ],
    );
}

#[test]
fn callout_title_takes_the_whitespace_before_its_line_ending() {
    // The title line, trailing space included, is one leaf: the next leaf
    // must start on a line.
    for ending in ["\n", "\r\n"] {
        let text = format!("> [!NOTE] {ending}> x{ending}");
        let live = leaves(&text, Mode::Live);
        let starts: Vec<&str> = live
            .iter()
            .map(|leaf| leaf.split(' ').next().unwrap())
            .collect();
        let title_end = 10 + ending.len();
        let body_end = title_end + 3 + ending.len();
        assert_eq!(
            starts,
            [
                format!("0..{title_end}"),
                format!("{title_end}..{body_end}")
            ],
            "{text:?}: {live:?}"
        );
    }
}
