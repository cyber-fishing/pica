//! Inline resolution is lossless, total and fast: on the spec corpus, on
//! arbitrary punctuation-heavy input and on pathological input.

// Tests may unwrap and panic freely.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
mod inline_support;

use std::time::{Duration, Instant};

use common::spec_examples;
use inline_support::{assert_inline_lossless, html};
use pica_markdown::{DialectFlags, SyntaxKind, SyntaxTree};
use proptest::prelude::*;

/// Every dialect layer.
const DIALECTS: [fn() -> DialectFlags; 3] = [
    DialectFlags::commonmark,
    DialectFlags::gfm,
    DialectFlags::pica,
];

#[test]
fn every_spec_example_resolves_losslessly_in_every_dialect() {
    for example in spec_examples() {
        for dialect in DIALECTS {
            assert_inline_lossless(&example.markdown, dialect());
        }
    }
}

/// Fragments that exercise every inline construct, container prefixes and
/// multi-byte text.
const FRAGMENTS: &[&str] = &[
    "*",
    "**",
    "***",
    "_",
    "__",
    "`",
    "``",
    "~",
    "~~",
    "^",
    "$",
    "$$",
    "[",
    "]",
    "(",
    ")",
    "!",
    "![",
    "<",
    ">",
    "&",
    "&amp;",
    "&#35;",
    "\\",
    "\\*",
    " ",
    "  ",
    "\t",
    "\n",
    "\r\n",
    "\r",
    "> ",
    "- ",
    "  ",
    "a",
    "ab",
    "中文",
    "🙂",
    "。",
    "e\u{301}",
    "http://x.y/z",
    "www.a.b",
    "a@b.c",
    "|",
    "[^1]",
    "[a]",
    "[a]: /u\n",
    "[^1]: n\n",
    "<a>",
    "</a>",
    "<!--",
    "-->",
    "<https://a.b>",
    "#",
    ":",
    "\"",
    "'",
    "=",
    "-",
    "+",
    ".",
    "x^2^",
    "H~2~O",
    "\\(",
    "\\)",
    "$a$",
    "$ 1 $",
];

fn fragments() -> impl Strategy<Value = String> {
    prop::collection::vec(prop::sample::select(FRAGMENTS), 0..40).prop_map(|parts| parts.concat())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(600))]

    #[test]
    fn fragments_resolve_losslessly(text in fragments()) {
        for dialect in DIALECTS {
            assert_inline_lossless(&text, dialect());
        }
    }

    #[test]
    fn arbitrary_text_resolves_losslessly(text in "\\PC{0,80}") {
        for dialect in DIALECTS {
            assert_inline_lossless(&text, dialect());
        }
    }
}

/// Input that is quadratic for a careless parser. The unmatched-opener
/// patterns that scan forward for a closer are in
/// `unmatched_openers_are_linear`.
fn pathological() -> Vec<(&'static str, String)> {
    let n = 10_000;
    vec![
        ("asterisks", "*".repeat(n)),
        ("open brackets", "[".repeat(n)),
        ("backticks", "`".repeat(n)),
        ("alternating backticks", "` ".repeat(n / 2)),
        (
            "nested brackets",
            format!("{}a{}", "[".repeat(n / 2), "]".repeat(n / 2)),
        ),
        (
            "nested images",
            format!("{}a{}", "![".repeat(n / 4), "](x)".repeat(n / 4)),
        ),
        ("star words", "*a ".repeat(n / 3)),
        ("underscore words", "_a_b ".repeat(n / 5)),
        (
            "nested emphasis",
            format!("{}a{}", "*a ".repeat(n / 3), " a*".repeat(n / 3)),
        ),
        ("mixed delimiters", "*_~^".repeat(n / 4)),
        ("tildes", "~a ".repeat(n / 3)),
        ("carets", "^a ".repeat(n / 3)),
        ("dollars", "$a ".repeat(n / 3)),
        ("open tags", "<a ".repeat(n / 3)),
        ("references", "[a][b]".repeat(n / 6)),
        ("footnote refs", "[^1]".repeat(n / 4)),
        ("entities", "&amp;".repeat(n / 5)),
        ("escapes", "\\*".repeat(n / 2)),
        ("soft breaks", "a\n".repeat(n / 2)),
        ("quoted lines", "> a\n".repeat(n / 4)),
        ("autolinks", "www.a.b/".repeat(n / 8)),
        ("emails", "a@b.c ".repeat(n / 6)),
        ("long word", "a".repeat(n)),
    ]
}

#[test]
fn pathological_input_terminates_quickly() {
    for (name, text) in pathological() {
        for dialect in DIALECTS {
            let started = Instant::now();
            assert_inline_lossless(&text, dialect());
            let _ = html(&text, dialect());
            assert!(
                started.elapsed() < Duration::from_secs(1),
                "{name} took {:?}",
                started.elapsed()
            );
        }
    }
}

/// Openers whose closer never comes; each makes a naive parser scan to the
/// end of the text.
const UNMATCHED_OPENERS: &[&str] = &[
    "[a](",
    "<?",
    "<!--",
    "<![CDATA[",
    "</",
    "<",
    "<a:",
    "[^",
    "[a](<",
    "<!A ",
];

#[test]
fn unmatched_openers_are_linear() {
    for opener in UNMATCHED_OPENERS {
        // The prefix keeps the line from starting an HTML block, so that the
        // text reaches the inline parser.
        let text = format!("a {}", opener.repeat(200_000 / opener.len()));
        for dialect in DIALECTS {
            let tree = SyntaxTree::parse(text.as_str(), dialect());
            let first = tree.top_level_block(0).map(|block| block.kind());
            assert_eq!(first, Some(SyntaxKind::Paragraph), "{opener:?}");
            let started = Instant::now();
            assert_inline_lossless(&text, dialect());
            assert!(
                started.elapsed() < Duration::from_millis(1500),
                "{opener:?} took {:?}",
                started.elapsed()
            );
        }
    }
}
