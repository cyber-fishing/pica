//! `doc_diagnostics` and `doc_apply_quickfix`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

mod common;

use common::{Fixture, fixture};
use pica_mcp::WriteMode;
use serde_json::{Value, json};

const FENCE_DOC: &str = "# 标题\n\n```rust\nlet x = 1;\n";
const TABLE_DOC: &str = "| a | b |\n|---|---|\n| 1 |\n| 2 | 3 |\n";

fn diagnostics(f: &mut Fixture) -> Vec<Value> {
    f.ok("doc_diagnostics", json!({ "path": "n.md" }))["diagnostics"]
        .as_array()
        .unwrap()
        .clone()
}

fn fix(f: &mut Fixture, revision: u64, code: &str, span: &Value, kind: &str) -> common::Reply {
    f.tool(
        "doc_apply_quickfix",
        json!({ "path": "n.md", "expected_revision": revision, "diagnostic_code": code,
                "span": span, "action_kind": kind }),
    )
}

#[test]
fn diagnostics_carry_spans_lines_and_fixes() {
    let mut f = fixture(WriteMode::ReadOnly, &[("n.md", FENCE_DOC.as_bytes())]);
    let reply = f.ok("doc_diagnostics", json!({ "path": "n.md" }));
    assert_eq!(reply["path"], "n.md");
    assert_eq!(reply["revision"], 1);
    let found = reply["diagnostics"].as_array().unwrap();
    assert_eq!(found.len(), 1, "{found:?}");
    let d = &found[0];
    assert_eq!(d["code"], "VMD001");
    assert_eq!(d["severity"], "error");
    assert_eq!(d["line"], 3);
    let start = FENCE_DOC.find("```").unwrap();
    assert_eq!(d["span"]["start"], start);
    assert!(d["span"]["end"].as_u64().unwrap() as usize <= FENCE_DOC.len());
    let kinds: Vec<&str> = d["fixes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|fix| fix["kind"].as_str().unwrap())
        .collect();
    assert!(kinds.contains(&"close_fence_at_end"), "{kinds:?}");
    assert!(d["fixes"][0]["edits"][0]["range"]["start"].is_u64());
}

#[test]
fn a_clean_document_has_no_diagnostics() {
    let mut f = fixture(WriteMode::ReadOnly, &[("n.md", b"# ok\n")]);
    assert!(diagnostics(&mut f).is_empty());
}

#[test]
fn quickfix_closes_an_unclosed_fence_and_the_diagnostic_disappears() {
    let mut f = fixture(WriteMode::AutoApply, &[("n.md", FENCE_DOC.as_bytes())]);
    let d = diagnostics(&mut f).remove(0);
    let reply = fix(&mut f, 1, "VMD001", &d["span"], "close_fence_at_end");
    assert!(!reply.is_error, "{}", reply.content);
    assert_eq!(reply.content["revision"], 2);
    assert!(diagnostics(&mut f).is_empty());
    assert_eq!(f.text("n.md"), format!("{FENCE_DOC}```\n"));
    assert_eq!(f.read("n.md"), format!("{FENCE_DOC}```\n").as_bytes());
    assert_eq!(f.undo("n.md"), FENCE_DOC);
}

#[test]
fn quickfix_pads_a_ragged_table_row() {
    let mut f = fixture(WriteMode::AutoApply, &[("n.md", TABLE_DOC.as_bytes())]);
    let found = diagnostics(&mut f);
    let d = found.iter().find(|d| d["code"] == "VMD104").unwrap();
    assert_eq!(d["line"], 3);
    let reply = fix(&mut f, 1, "VMD104", &d["span"], "pad_table_row");
    assert!(!reply.is_error, "{}", reply.content);
    assert!(diagnostics(&mut f).iter().all(|d| d["code"] != "VMD104"));
    assert_eq!(f.undo("n.md"), TABLE_DOC);
}

#[test]
fn unknown_fixes_are_quickfix_not_found() {
    let mut f = fixture(WriteMode::AutoApply, &[("n.md", FENCE_DOC.as_bytes())]);
    let d = diagnostics(&mut f).remove(0);
    let start = d["span"]["start"].as_u64().unwrap();
    let end = d["span"]["end"].as_u64().unwrap();
    let wrong_span = json!({ "start": start, "end": end - 1 });
    for (code, span, kind) in [
        ("VMD001", &wrong_span, "close_fence_at_end"),
        ("VMD001", &d["span"], "pad_table_row"),
        ("VMD001", &d["span"], "no_such_kind"),
        ("VMD002", &d["span"], "close_fence_at_end"),
        ("VMD999", &d["span"], "close_fence_at_end"),
    ] {
        let reply = fix(&mut f, 1, code, span, kind);
        assert_eq!(reply.code(), "QUICKFIX_NOT_FOUND", "{code} {kind}");
    }
    assert_eq!(f.text("n.md"), FENCE_DOC);
}

#[test]
fn a_stale_revision_is_a_conflict_and_the_second_application_finds_nothing() {
    let mut f = fixture(WriteMode::AutoApply, &[("n.md", FENCE_DOC.as_bytes())]);
    let d = diagnostics(&mut f).remove(0);
    assert!(!fix(&mut f, 1, "VMD001", &d["span"], "close_fence_at_end").is_error);
    let stale = fix(&mut f, 1, "VMD001", &d["span"], "close_fence_at_end");
    assert_eq!(stale.code(), "REVISION_CONFLICT");
    assert_eq!(stale.content["current_revision"], 2);
    let again = fix(&mut f, 2, "VMD001", &d["span"], "close_fence_at_end");
    assert_eq!(again.code(), "QUICKFIX_NOT_FOUND");
}

#[test]
fn modes_gate_the_quickfix() {
    let mut f = fixture(WriteMode::ReviewRequired, &[("n.md", FENCE_DOC.as_bytes())]);
    let d = diagnostics(&mut f).remove(0);
    let reply = fix(&mut f, 1, "VMD001", &d["span"], "close_fence_at_end");
    assert_eq!(reply.content["status"], "pending_review");
    assert_eq!(f.text("n.md"), FENCE_DOC);
    let id = f.server.proposals().next().unwrap().id;
    f.server.accept_proposal(id).unwrap();
    assert!(diagnostics(&mut f).is_empty());

    let mut ro = fixture(WriteMode::ReadOnly, &[("n.md", FENCE_DOC.as_bytes())]);
    let reply = fix(&mut ro, 0, "VMD001", &json!({ "start": 0, "end": 1 }), "x");
    assert_eq!(reply.code(), "WRITE_FORBIDDEN");
}

#[test]
fn lint_diagnostics_and_single_fixes_use_the_shared_configuration() {
    let mut f = fixture(
        WriteMode::AutoApply,
        &[
            ("n.md", "中文😀 \r\n".as_bytes()),
            (
                ".pica-lint.toml",
                b"version = 1\n[rules]\ntrailing_whitespace = \"error\"\n",
            ),
        ],
    );
    let found = diagnostics(&mut f);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["code"], "VML001");
    assert_eq!(found[0]["severity"], "error");
    let reply = fix(
        &mut f,
        1,
        "VML001",
        &found[0]["span"],
        "remove_trailing_whitespace",
    );
    assert!(!reply.is_error, "{}", reply.content);
    assert_eq!(f.text("n.md"), "中文😀\r\n");
    assert!(diagnostics(&mut f).is_empty());
    assert_eq!(f.undo("n.md"), "中文😀 \r\n");
}

#[test]
fn batch_lint_fixes_are_atomic_revision_guarded_and_one_undo_step() {
    const SOURCE: &str = "中文😀 \r\n\r\n \r\n\r\n- one\r\n* two\r\n";
    const FIXED: &str = "中文😀\r\n\r\n- one\r\n- two\r\n";
    let mut f = fixture(WriteMode::AutoApply, &[("n.md", SOURCE.as_bytes())]);
    let found = diagnostics(&mut f);
    for code in ["VML001", "VML002", "VML003"] {
        assert!(found.iter().any(|d| d["code"] == code), "{found:?}");
    }
    let reply = f.ok(
        "doc_apply_lint_fixes",
        json!({ "path": "n.md", "expected_revision": 1 }),
    );
    assert_eq!(reply["revision"], 2);
    assert_eq!(f.text("n.md"), FIXED);
    assert_eq!(f.read("n.md"), FIXED.as_bytes());
    assert!(diagnostics(&mut f).is_empty());

    let stale = f.fail(
        "doc_apply_lint_fixes",
        json!({ "path": "n.md", "expected_revision": 1 }),
    );
    assert_eq!(stale.code(), "REVISION_CONFLICT");
    assert_eq!(stale.content["current_revision"], 2);
    assert_eq!(f.undo("n.md"), SOURCE);
    assert_eq!(
        f.read("n.md"),
        FIXED.as_bytes(),
        "undo stays in memory until saved"
    );
}

#[test]
fn batch_lint_fixes_support_human_review_and_report_an_empty_fix_set() {
    let mut f = fixture(WriteMode::ReviewRequired, &[("n.md", b"title \n")]);
    let reply = f.ok(
        "doc_apply_lint_fixes",
        json!({ "path": "n.md", "expected_revision": 1 }),
    );
    assert_eq!(reply["status"], "pending_review");
    assert_eq!(f.text("n.md"), "title \n");
    assert_eq!(f.read("n.md"), b"title \n");
    let id = f.server.proposals().next().unwrap().id;
    f.server.accept_proposal(id).unwrap();
    assert_eq!(f.text("n.md"), "title\n");
    assert_eq!(f.undo("n.md"), "title \n");

    let mut clean = fixture(WriteMode::AutoApply, &[("n.md", b"title\n")]);
    let reply = clean.fail(
        "doc_apply_lint_fixes",
        json!({ "path": "n.md", "expected_revision": 1 }),
    );
    assert_eq!(reply.code(), "QUICKFIX_NOT_FOUND");
    assert_eq!(clean.text("n.md"), "title\n");
}
