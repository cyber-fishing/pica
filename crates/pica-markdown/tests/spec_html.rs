//! CommonMark 0.31.2 conformance: every official example is parsed with the
//! strict CommonMark dialect, rendered to HTML and compared byte for byte
//! with the expected output.
//!
//! `tests/spec/known_failures.txt` lists the examples that do not pass yet.
//! The test asserts that the set of failing examples equals that file, so it
//! fails both when something regresses and when an example starts passing
//! without the file being updated.

// Tests may unwrap and panic freely.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::collections::BTreeSet;

use common::spec_examples;
use pica_markdown::{DialectFlags, HtmlOptions, RawHtml, SyntaxTree, UrlPolicy, render_html};

fn known_failures() -> BTreeSet<u64> {
    include_str!("spec/known_failures.txt")
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| line.parse().expect("example number"))
        .collect()
}

#[test]
fn commonmark_examples_render_like_the_reference_implementation() {
    let examples = spec_examples();
    assert_eq!(examples.len(), 652);
    let options = HtmlOptions {
        raw_html: RawHtml::Passthrough,
        urls: UrlPolicy::AsWritten,
    };
    let mut failing = BTreeSet::new();
    let mut report = Vec::new();
    for example in &examples {
        let tree = SyntaxTree::parse(example.markdown.as_str(), DialectFlags::commonmark());
        let html = render_html(&tree, example.markdown.as_str(), options);
        if html != example.html {
            failing.insert(example.number);
            report.push(format!(
                "example {} ({})\n--- markdown ---\n{:?}\n--- expected ---\n{:?}\n--- actual ---\n{:?}",
                example.number, example.section, example.markdown, example.html, html
            ));
        }
    }
    println!(
        "{}/{} examples pass",
        examples.len() - failing.len(),
        examples.len()
    );
    let known = known_failures();
    let regressions: Vec<_> = failing.difference(&known).collect();
    let fixed: Vec<_> = known.difference(&failing).collect();
    if std::env::var_os("SPEC_VERBOSE").is_some() {
        println!("{}", report.join("\n\n"));
    }
    assert!(
        regressions.is_empty(),
        "examples that fail but are not in known_failures.txt: {regressions:?}"
    );
    assert!(
        fixed.is_empty(),
        "examples that pass but are still in known_failures.txt: {fixed:?}"
    );
}
