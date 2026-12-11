//! `doc_outline` and `doc_read` by section.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

mod common;

use common::fixture;
use pica_mcp::WriteMode;
use serde_json::{Value, json};

const DOC: &str = "# Top\n\nintro\n\n### Deep\n\ndeep text\n\n## Mid\n\nSetext\n======\n\nSub\n---\n\n\
                   # Top\n\n## 你好 🙂 World\n\nend\n";

fn range(value: &Value) -> (usize, usize) {
    (
        value["start"].as_u64().unwrap() as usize,
        value["end"].as_u64().unwrap() as usize,
    )
}

/// Checks the outline of `doc`, which is `DOC` with any line ending.
fn check_outline(doc: &str) {
    let mut f = fixture(WriteMode::ReadOnly, &[("n.md", doc.as_bytes())]);
    let outline = f.ok("doc_outline", json!({ "path": "n.md" }));
    assert_eq!(outline["path"], "n.md");
    assert_eq!(outline["revision"], 1);
    let headings = outline["headings"].as_array().unwrap();
    let slugs: Vec<&str> = headings
        .iter()
        .map(|h| h["slug"].as_str().unwrap())
        .collect();
    assert_eq!(
        slugs,
        ["top", "deep", "mid", "setext", "sub", "top-1", "你好-world"]
    );
    let titles: Vec<&str> = headings
        .iter()
        .map(|h| h["title"].as_str().unwrap())
        .collect();
    assert_eq!(
        titles,
        [
            "Top",
            "Deep",
            "Mid",
            "Setext",
            "Sub",
            "Top",
            "你好 🙂 World"
        ]
    );
    let levels: Vec<u64> = headings
        .iter()
        .map(|h| h["level"].as_u64().unwrap())
        .collect();
    assert_eq!(levels, [1, 3, 2, 1, 2, 1, 2]);

    let at = |needle: &str, from: usize| from + doc[from..].find(needle).unwrap();
    let top = 0;
    let deep = at("### Deep", 0);
    let mid = at("## Mid", 0);
    let setext = at("Setext", 0);
    let sub = at("Sub", setext);
    let top1 = at("# Top", 5);
    let cjw = at("## 你好", 0);
    let end = doc.len();
    let expected_sections = [
        (top, setext),
        (deep, mid),
        (mid, setext),
        (setext, top1),
        (sub, top1),
        (top1, end),
        (cjw, end),
    ];
    for (heading, expected) in headings.iter().zip(expected_sections) {
        assert_eq!(range(&heading["section_range"]), expected, "{heading}");
        assert_eq!(range(&heading["range"]).0, expected.0);
    }
    // The title range covers exactly the title text.
    let atx = &headings[6];
    let (start, end_title) = range(&atx["title_range"]);
    assert_eq!(&doc[start..end_title], "你好 🙂 World");
    let (start, end_title) = range(&headings[0]["title_range"]);
    assert_eq!(&doc[start..end_title], "Top");
    // 1-based lines.
    let lines: Vec<u64> = headings
        .iter()
        .map(|h| h["line"].as_u64().unwrap())
        .collect();
    assert_eq!(lines, [1, 5, 9, 11, 14, 17, 19]);
}

#[test]
fn outline_covers_nesting_setext_duplicates_cjk_and_level_jumps() {
    check_outline(DOC);
}

#[test]
fn outline_with_crlf_has_the_same_structure() {
    check_outline(&DOC.replace('\n', "\r\n"));
}

#[test]
fn outline_of_a_document_without_headings_is_empty() {
    let mut f = fixture(WriteMode::ReadOnly, &[("n.md", b"just text\n")]);
    let outline = f.ok("doc_outline", json!({ "path": "n.md" }));
    assert_eq!(outline["headings"], json!([]));
}

#[test]
fn doc_read_returns_a_section_and_rejects_conflicting_selectors() {
    let mut f = fixture(WriteMode::ReadOnly, &[("n.md", DOC.as_bytes())]);
    let reply = f.ok("doc_read", json!({ "path": "n.md", "section_slug": "mid" }));
    let start = DOC.find("## Mid").unwrap();
    let end = DOC.find("Setext\n").unwrap();
    assert_eq!(reply["text"], &DOC[start..end]);
    assert_eq!(range(&reply["range"]), (start, end));

    let last = f.ok(
        "doc_read",
        json!({ "path": "n.md", "section_slug": "你好-world" }),
    );
    assert_eq!(last["text"], "## 你好 🙂 World\n\nend\n");

    let both = f.fail(
        "doc_read",
        json!({ "path": "n.md", "section_slug": "mid", "line_range": { "start": 1, "end": 2 } }),
    );
    assert_eq!(both.code(), "INVALID_ARGUMENT");

    let unknown = f.fail(
        "doc_read",
        json!({ "path": "n.md", "section_slug": "nope" }),
    );
    assert_eq!(unknown.code(), "SECTION_NOT_FOUND");
    let slugs = unknown.content["available_slugs"].as_array().unwrap();
    assert_eq!(slugs.len(), 7);
    assert_eq!(slugs[0], "top");
}

#[test]
fn unknown_slug_lists_at_most_fifty_slugs() {
    let doc: String = (0..60).map(|i| format!("# h{i}\n")).collect();
    let mut f = fixture(WriteMode::ReadOnly, &[("n.md", doc.as_bytes())]);
    let unknown = f.fail(
        "doc_read",
        json!({ "path": "n.md", "section_slug": "nope" }),
    );
    assert_eq!(
        unknown.content["available_slugs"].as_array().unwrap().len(),
        50
    );
}
