//! `doc_edit_section`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

mod common;

use common::fixture;
use pica_mcp::{ProposalOutcome, WriteMode};
use serde_json::json;

fn crlf(text: &str) -> String {
    text.replace('\n', "\r\n")
}

fn edit_args(slug: &str, mode: &str, markdown: &str, revision: u64) -> serde_json::Value {
    json!({ "path": "n.md", "expected_revision": revision, "section_slug": slug,
            "mode": mode, "markdown": markdown })
}

/// (name, original, slug, [replace, append, prepend, insert_after] results)
/// for the markdown `new\nline`; all in LF.
const CASES: [(&str, &str, &str, [&str; 4]); 4] = [
    (
        "middle",
        "# A\n\nold\n\n# B\n\nb\n",
        "a",
        [
            "# A\n\nnew\nline\n\n# B\n\nb\n",
            "# A\n\nold\n\nnew\nline\n\n# B\n\nb\n",
            "# A\n\nnew\nline\n\nold\n\n# B\n\nb\n",
            "# A\n\nold\n\nnew\nline\n\n# B\n\nb\n",
        ],
    ),
    (
        "last without trailing newline",
        "# A\n\nold\n\n# B\n\nb",
        "b",
        [
            "# A\n\nold\n\n# B\n\nnew\nline\n",
            "# A\n\nold\n\n# B\n\nb\n\nnew\nline\n",
            "# A\n\nold\n\n# B\n\nnew\nline\n\nb",
            "# A\n\nold\n\n# B\n\nb\n\nnew\nline\n",
        ],
    ),
    (
        "empty section",
        "# A\n# B\n\nb\n",
        "a",
        [
            "# A\n\nnew\nline\n\n# B\n\nb\n",
            "# A\n\nnew\nline\n\n# B\n\nb\n",
            "# A\n\nnew\nline\n\n# B\n\nb\n",
            "# A\n\nnew\nline\n\n# B\n\nb\n",
        ],
    ),
    (
        "heading right after the text",
        "# A\nold\n# B\nb\n",
        "a",
        [
            "# A\n\nnew\nline\n\n# B\nb\n",
            "# A\nold\n\nnew\nline\n\n# B\nb\n",
            "# A\n\nnew\nline\n\nold\n# B\nb\n",
            "# A\nold\n\nnew\nline\n\n# B\nb\n",
        ],
    ),
];

const MODES: [&str; 4] = ["replace", "append", "prepend", "insert_after"];

#[test]
fn every_mode_normalises_exactly_in_lf_and_crlf_documents() {
    for (name, original, slug, expected) in CASES {
        for (mode, want) in MODES.into_iter().zip(expected) {
            for eol_crlf in [false, true] {
                let (doc, want) = if eol_crlf {
                    (crlf(original), crlf(want))
                } else {
                    (original.to_owned(), want.to_owned())
                };
                // Markdown arrives in the opposite style to the document.
                let markdown = if eol_crlf {
                    "new\nline\n\n"
                } else {
                    "\r\nnew\r\nline\r\n"
                };
                let mut f = fixture(WriteMode::AutoApply, &[("n.md", doc.as_bytes())]);
                let reply = f.ok("doc_edit_section", edit_args(slug, mode, markdown, 0));
                assert_eq!(reply["status"], "applied", "{name} {mode}");
                assert_eq!(reply["revision"], 1);
                assert_eq!(f.text("n.md"), want, "{name} / {mode} / crlf={eol_crlf}");
                assert_eq!(f.read("n.md"), want.as_bytes(), "{name} / {mode} saved");
                // One undo step restores the original bytes.
                assert_eq!(f.undo("n.md"), doc, "{name} / {mode} undo");
            }
        }
    }
}

#[test]
fn insert_after_places_a_sibling_after_the_whole_section_including_subsections() {
    let doc = "# A\n\na\n\n## Sub\n\ns\n\n# B\n";
    let mut f = fixture(WriteMode::AutoApply, &[("n.md", doc.as_bytes())]);
    f.ok(
        "doc_edit_section",
        edit_args("a", "insert_after", "# New\n\nn", 0),
    );
    assert_eq!(
        f.text("n.md"),
        "# A\n\na\n\n## Sub\n\ns\n\n# New\n\nn\n\n# B\n"
    );
}

#[test]
fn a_heading_without_a_line_ending_takes_the_documents_dominant_style() {
    let doc = "# A\r\n\r\ntext\r\n# B";
    let mut f = fixture(WriteMode::AutoApply, &[("n.md", doc.as_bytes())]);
    f.ok("doc_edit_section", edit_args("b", "append", "x\ny", 0));
    assert_eq!(f.text("n.md"), "# A\r\n\r\ntext\r\n# B\r\n\r\nx\r\ny\r\n");
}

#[test]
fn replacing_with_blank_markdown_clears_the_body_and_other_modes_refuse_it() {
    let mut f = fixture(WriteMode::AutoApply, &[("n.md", b"# A\n\nold\n\n# B\n")]);
    let reply = f.fail("doc_edit_section", edit_args("a", "append", " \n", 0));
    assert_eq!(reply.code(), "INVALID_ARGUMENT");
    f.ok("doc_edit_section", edit_args("a", "replace", "", 0));
    assert_eq!(f.text("n.md"), "# A\n\n# B\n");
    // Clearing the last section leaves just its heading.
    f.ok("doc_edit_section", edit_args("b", "replace", "", 1));
    assert_eq!(f.text("n.md"), "# A\n\n# B\n");
}

#[test]
fn other_sections_stay_byte_identical_with_cjk_content() {
    let doc = "# 你好 🙂\r\n\r\n旧\r\n\r\n# 再见\r\n\r\n尾\r\n";
    let mut f = fixture(WriteMode::AutoApply, &[("n.md", doc.as_bytes())]);
    f.ok("doc_edit_section", edit_args("你好", "replace", "新 🙂", 0));
    assert_eq!(
        f.text("n.md"),
        "# 你好 🙂\r\n\r\n新 🙂\r\n\r\n# 再见\r\n\r\n尾\r\n"
    );
}

#[test]
fn failures_are_reported_and_change_nothing() {
    let doc = "# A\n\nold\n";
    let mut f = fixture(WriteMode::AutoApply, &[("n.md", doc.as_bytes())]);
    let unknown = f.fail("doc_edit_section", edit_args("zzz", "append", "x", 0));
    assert_eq!(unknown.code(), "SECTION_NOT_FOUND");
    assert_eq!(unknown.content["available_slugs"], json!(["a"]));
    f.ok("doc_edit_section", edit_args("a", "append", "x", 0));
    let stale = f.fail("doc_edit_section", edit_args("a", "append", "y", 0));
    assert_eq!(stale.code(), "REVISION_CONFLICT");
    assert_eq!(stale.content["current_revision"], 1);
    assert_eq!(f.text("n.md"), "# A\n\nold\n\nx\n");
    let bad_mode = f.rpc(
        "tools/call",
        json!({ "name": "doc_edit_section", "arguments": edit_args("a", "explode", "x", 1) }),
    );
    assert_eq!(bad_mode["error"]["code"], -32602);
}

#[test]
fn review_required_makes_a_proposal_that_a_human_accepts() {
    let doc = "# A\n\nold\n";
    let mut f = fixture(WriteMode::ReviewRequired, &[("n.md", doc.as_bytes())]);
    let reply = f.ok("doc_edit_section", edit_args("a", "replace", "new", 0));
    assert_eq!(reply["status"], "pending_review");
    assert_eq!(f.text("n.md"), doc);
    assert_eq!(f.read("n.md"), doc.as_bytes());
    let id = f.server.proposals().next().unwrap().id;
    let outcome = f.server.accept_proposal(id).unwrap();
    assert!(matches!(outcome, ProposalOutcome::Edited { .. }));
    assert_eq!(f.text("n.md"), "# A\n\nnew\n");
    assert_eq!(f.read("n.md"), b"# A\n\nnew\n");
}

#[test]
fn read_only_refuses() {
    let mut f = fixture(WriteMode::ReadOnly, &[("n.md", b"# A\n")]);
    let reply = f.fail("doc_edit_section", edit_args("a", "append", "x", 0));
    assert_eq!(reply.code(), "WRITE_FORBIDDEN");
}
