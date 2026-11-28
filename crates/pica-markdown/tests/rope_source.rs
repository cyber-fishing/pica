//! Parsing a chunked [`Rope`] (directly or through its sequential reader)
//! gives the tree of the same text as a plain `&str`, with CRLF, CJK, emoji
//! and combining marks falling across chunk boundaries.

// Tests may unwrap and panic freely.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::first_difference;
use pica_buffer::Rope;
use pica_markdown::{DialectFlags, SyntaxTree};

fn corpus() -> String {
    concat!(
        "# 标题 🙂\r\n\r\n",
        "段落 with e\u{301} and 👩🏽\u{200d}💻, **粗体** and [link](a b.md).\r\n",
        "> quote 中文\r\n> - nested\r\n>   - deeper 🙂\r\n\r\n",
        "```rust\r\nfn main() {}\r\n```\r\n\r\n",
        "| 名 | 值 |\r\n| --- | ---: |\r\n| 中🙂 | 42 |\r\n\r\n",
        "- [ ] task\n- [x] done\n\n"
    )
    .repeat(120)
}

#[test]
fn rope_and_reader_trees_equal_the_str_tree() {
    let text = corpus();
    let rope = Rope::from(text.as_str());
    assert!(rope.chunks().count() > 8, "the text spans many chunks");
    let flags = DialectFlags::pica();
    let expected = SyntaxTree::parse(text.as_str(), flags);
    for (name, actual) in [
        ("rope", SyntaxTree::parse(&rope, flags)),
        ("reader", SyntaxTree::parse(&rope.reader(), flags)),
    ] {
        assert_eq!(
            actual.top_level_count(),
            expected.top_level_count(),
            "{name}"
        );
        assert!(
            actual.green() == expected.green(),
            "{name}: {}",
            first_difference(&actual, &expected, &text)
        );
    }
}
