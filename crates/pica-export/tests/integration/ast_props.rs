//! Randomised robustness test: conversion never panics and always yields
//! valid JSON with the right API version.

// Tests may unwrap and panic freely.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_export::{AstOptions, RawHtmlPolicy, to_pandoc};
use pica_markdown::{DialectFlags, SyntaxTree};
use serde_json::{Value, json};

/// Fragments that exercise every construct and their delimiters.
const FRAGMENTS: &[&str] = &[
    "# ",
    "## ",
    "- ",
    "* ",
    "1. ",
    "2) ",
    "> ",
    "> [!NOTE] ",
    "[ ] ",
    "- [x] ",
    "```",
    "```rust\n",
    "~~~",
    "$$\n",
    "$",
    "|",
    "| a | b |\n|:-|-:|\n",
    "---\n",
    "+++\n",
    "***",
    "    ",
    "\t",
    "\n",
    "\n\n",
    "\r\n",
    "[a]",
    "[a](",
    ")",
    "](/u \"t\")",
    "![",
    "[^1]",
    "[^1]: ",
    "[ref]: /x\n",
    "<b>",
    "</b>",
    "<script>",
    "<div onclick=x>",
    "&amp;",
    "&#x4e2d;",
    "\\",
    "*",
    "**",
    "_",
    "~",
    "^",
    "`",
    "``",
    "中文",
    "🙂",
    "e\u{301}",
    "text",
    " ",
    "  \n",
    "<https://x.org>",
    "www.x.org",
    "javascript:x",
];

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        // xorshift64
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, bound: usize) -> usize {
        usize::try_from(self.next() % bound as u64).unwrap()
    }
}

#[test]
fn random_documents_convert_to_valid_json() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for round in 0..600 {
        let pieces = 1 + rng.below(60);
        let markdown: String = (0..pieces)
            .map(|_| FRAGMENTS[rng.below(FRAGMENTS.len())])
            .collect();
        let tree = SyntaxTree::parse(markdown.as_str(), DialectFlags::pica());
        for raw_html in [RawHtmlPolicy::Sanitize, RawHtmlPolicy::Drop] {
            let doc = to_pandoc(
                &tree,
                markdown.as_str(),
                &AstOptions {
                    raw_html,
                    ..AstOptions::default()
                },
            );
            let parsed: Value = serde_json::from_str(&doc.to_json())
                .unwrap_or_else(|error| panic!("round {round}: {error}\n{markdown:?}"));
            assert_eq!(
                parsed["pandoc-api-version"],
                json!([1, 23, 1]),
                "{markdown:?}"
            );
            assert!(parsed["blocks"].is_array(), "{markdown:?}");
            assert!(parsed["meta"].is_object(), "{markdown:?}");
            assert_eq!(&parsed, doc.as_value());
        }
    }
}

#[test]
fn json_output_is_deterministic() {
    let markdown = "# T\n\n- a\n- b\n\n| x | y |\n|---|---|\n| 1 | 2 |\n";
    let tree = SyntaxTree::parse(markdown, DialectFlags::pica());
    let first = to_pandoc(&tree, markdown, &AstOptions::default()).to_json();
    let second = to_pandoc(&tree, markdown, &AstOptions::default()).to_json();
    assert_eq!(first, second);
}
