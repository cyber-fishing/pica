//! Full `debug_tree` snapshots pinning exact token attribution: partially
//! consumed tabs, ATX closing sequences, table escapes, multi-line link
//! definitions and byte order marks.

// Tests may unwrap and panic freely.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::pica_shape;
use pica_markdown::{DialectFlags, SyntaxTree, debug_tree};

fn dump(input: &str) -> String {
    debug_tree(
        &SyntaxTree::parse(input, DialectFlags::pica()).root(),
        input,
    )
}

#[test]
fn partially_consumed_tabs_stay_with_the_following_segment() {
    assert_eq!(
        dump(">\tcode\n"),
        "Document@0..7\n  BlockQuote@0..7\n    QuoteMarker@0..1\n      GreaterThan@0..1 \">\"\n    \
         Paragraph@1..7\n      Whitespace@1..2 \"\\t\"\n      InlineContent@2..6\n        \
         Text@2..6 \"code\"\n      LineEnding@6..7 \"\\n\"\n"
    );
    assert_eq!(
        dump("-\t\tcode\n"),
        "Document@0..8\n  List@0..8 [TIGHT_LIST]\n    ListItem@0..8\n      ListMarker@0..1\n        \
         HyphenRun@0..1 \"-\"\n      IndentedCodeBlock@1..8\n        Whitespace@1..3 \"\\t\\t\"\n        \
         Text@3..7 \"code\"\n        LineEnding@7..8 \"\\n\"\n"
    );
}

#[test]
fn atx_heading_with_closing_sequence() {
    assert_eq!(
        dump("## Closed ##  \n"),
        "Document@0..15\n  Heading@0..15\n    HeadingMarker@0..2\n      HashRun@0..2 \"##\"\n    \
         Whitespace@2..3 \" \"\n    InlineContent@3..9\n      Text@3..9 \"Closed\"\n    \
         Whitespace@9..10 \" \"\n    HeadingMarker@10..12\n      HashRun@10..12 \"##\"\n    \
         Whitespace@12..14 \"  \"\n    LineEnding@14..15 \"\\n\"\n"
    );
}

#[test]
fn table_cells_keep_escaped_pipes() {
    assert_eq!(
        dump("|a|\n|-|\n| 1 \\| 2 |\n"),
        "Document@0..19\n  Table@0..19\n    TableHeaderRow@0..4\n      Pipe@0..1 \"|\"\n      \
         TableCell@1..2\n        InlineContent@1..2\n          Text@1..2 \"a\"\n      Pipe@2..3 \"|\"\n      \
         LineEnding@3..4 \"\\n\"\n    TableDelimiterRow@4..8\n      Pipe@4..5 \"|\"\n      \
         TableCell@5..6\n        HyphenRun@5..6 \"-\"\n      Pipe@6..7 \"|\"\n      LineEnding@7..8 \"\\n\"\n    \
         TableBodyRow@8..19\n      Pipe@8..9 \"|\"\n      TableCell@9..17\n        Whitespace@9..10 \" \"\n        \
         InlineContent@10..16\n          Text@10..11 \"1\"\n          Whitespace@11..12 \" \"\n          \
         Backslash@12..13 \"\\\\\"\n          Pipe@13..14 \"|\"\n          Whitespace@14..15 \" \"\n          \
         Text@15..16 \"2\"\n        Whitespace@16..17 \" \"\n      Pipe@17..18 \"|\"\n      \
         LineEnding@18..19 \"\\n\"\n"
    );
}

#[test]
fn multi_line_link_definition_roles() {
    assert_eq!(
        dump("[Foo]:\n  /url\n \"t\"\n"),
        "Document@0..19\n  LinkReferenceDefinition@0..19 [HAS_REFERENCES]\n    RefLabel@0..5\n      \
         OpenBracket@0..1 \"[\"\n      Text@1..4 \"Foo\"\n      CloseBracket@4..5 \"]\"\n    \
         Colon@5..6 \":\"\n    LineEnding@6..7 \"\\n\"\n    Whitespace@7..9 \"  \"\n    \
         Destination@9..13\n      OtherPunct@9..10 \"/\"\n      Text@10..13 \"url\"\n    \
         LineEnding@13..14 \"\\n\"\n    Whitespace@14..15 \" \"\n    Title@15..18\n      \
         Quote@15..16 \"\\\"\"\n      Text@16..17 \"t\"\n      Quote@17..18 \"\\\"\"\n    \
         LineEnding@18..19 \"\\n\"\n"
    );
}

#[test]
fn byte_order_mark_leads_the_first_block() {
    assert_eq!(
        dump("\u{feff}+++\n+++\n"),
        "Document@0..11\n  Frontmatter@0..11\n    ByteOrderMark@0..3 \"\\u{feff}\"\n    \
         OpenFence@3..6\n      Plus@3..4 \"+\"\n      Plus@4..5 \"+\"\n      Plus@5..6 \"+\"\n    \
         LineEnding@6..7 \"\\n\"\n    CloseFence@7..10\n      Plus@7..8 \"+\"\n      Plus@8..9 \"+\"\n      \
         Plus@9..10 \"+\"\n    LineEnding@10..11 \"\\n\"\n"
    );
    // A byte order mark anywhere else is ordinary text.
    assert_eq!(
        pica_shape("a\n\u{feff}# b\n"),
        "(Document (Paragraph InlineContent))"
    );
}
