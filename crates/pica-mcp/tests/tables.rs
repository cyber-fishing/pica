//! `doc_edit_table`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

mod common;

use common::{Fixture, fixture};
use pica_mcp::WriteMode;
use serde_json::{Value, json};

const DOC: &str = "\
| 名称 | a\\|b |
|:--|--:|
| 你好 | x |
| 🙂 | y |

text

> | q1 | q2 |
> | -- | -- |
> | 1 | 2 |

| z |
|---|
| 9 |

- item

  | l |
  |---|
  | 5 |
";

fn edit(f: &mut Fixture, index: usize, op: Value) -> common::Reply {
    let revision = f.revision("n.md");
    f.tool(
        "doc_edit_table",
        json!({ "path": "n.md", "expected_revision": revision, "table_index": index, "op": op }),
    )
}

/// Applies `op` to table `index` of `DOC`, checks that exactly the lines in
/// `changes` (from, to) differ, and that one undo restores the document.
fn check(index: usize, op: Value, changes: &[(&str, &str)]) {
    let mut f = fixture(WriteMode::AutoApply, &[("n.md", DOC.as_bytes())]);
    let reply = edit(&mut f, index, op.clone());
    assert!(!reply.is_error, "{op}: {}", reply.content);
    assert_eq!(reply.content["revision"], 2);
    let mut expected = DOC.to_owned();
    for (from, to) in changes {
        assert!(expected.contains(from), "bad expectation {from:?}");
        expected = expected.replacen(from, to, 1);
    }
    assert_eq!(f.text("n.md"), expected, "{op}");
    assert_eq!(f.read("n.md"), expected.as_bytes());
    assert_eq!(f.undo("n.md"), DOC, "{op} undo");
}

#[test]
fn set_cell_escapes_pipes_and_newlines_and_keeps_cjk_neighbours() {
    check(
        0,
        json!({ "type": "set_cell", "row": 1, "column": 0, "text": "a|b\nc" }),
        &[("| 你好 | x |", "| a\\|b<br>c | x |")],
    );
    check(
        0,
        json!({ "type": "set_cell", "row": 0, "column": 1, "text": "新 🙂" }),
        &[("| 名称 | a\\|b |", "| 名称 | 新 🙂 |")],
    );
}

#[test]
fn rows_are_inserted_and_deleted() {
    check(
        0,
        json!({ "type": "insert_row", "at": 1 }),
        &[("|:--|--:|\n", "|:--|--:|\n| | |\n")],
    );
    check(
        0,
        json!({ "type": "insert_row", "at": 3 }),
        &[("| 🙂 | y |\n", "| 🙂 | y |\n| | |\n")],
    );
    check(
        0,
        json!({ "type": "delete_row", "row": 2 }),
        &[("| 🙂 | y |\n", "")],
    );
}

#[test]
fn columns_are_inserted_deleted_and_aligned() {
    check(
        0,
        json!({ "type": "delete_column", "column": 0 }),
        &[
            ("| 名称 | a\\|b |", "| a\\|b |"),
            ("|:--|--:|", "|--:|"),
            ("| 你好 | x |", "| x |"),
            ("| 🙂 | y |", "| y |"),
        ],
    );
    check(
        0,
        json!({ "type": "set_alignment", "column": 0, "alignment": "center" }),
        &[("|:--|--:|", "|:---:|--:|")],
    );
    check(
        0,
        json!({ "type": "set_alignment", "column": 1, "alignment": "none" }),
        &[("|:--|--:|", "|:--|---|")],
    );
}

#[test]
fn insert_column_touches_every_row() {
    let mut f = fixture(WriteMode::AutoApply, &[("n.md", DOC.as_bytes())]);
    let reply = edit(&mut f, 3, json!({ "type": "insert_column", "at": 1 }));
    assert!(!reply.is_error, "{}", reply.content);
    let text = f.text("n.md");
    assert!(
        text.contains("  | l | |\n  |--- | --- |\n  | 5 | |\n"),
        "{text}"
    );
    assert_eq!(f.undo("n.md"), DOC);
}

#[test]
fn tables_in_quotes_second_tables_and_list_items_are_addressed_in_document_order() {
    check(
        1,
        json!({ "type": "set_cell", "row": 1, "column": 1, "text": "二" }),
        &[("> | 1 | 2 |", "> | 1 | 二 |")],
    );
    check(
        2,
        json!({ "type": "set_cell", "row": 1, "column": 0, "text": "10" }),
        &[("| 9 |", "| 10 |")],
    );
    check(
        3,
        json!({ "type": "set_cell", "row": 1, "column": 0, "text": "6" }),
        &[("  | 5 |", "  | 6 |")],
    );
    check(
        1,
        json!({ "type": "insert_row", "at": 2 }),
        &[("> | 1 | 2 |\n", "> | 1 | 2 |\n> | | |\n")],
    );
}

#[test]
fn bad_indexes_and_operations_fail_without_changing_anything() {
    let mut f = fixture(WriteMode::AutoApply, &[("n.md", DOC.as_bytes())]);
    let missing = edit(
        &mut f,
        4,
        json!({ "type": "set_cell", "row": 0, "column": 0, "text": "x" }),
    );
    assert_eq!(missing.code(), "TABLE_NOT_FOUND");
    assert_eq!(missing.content["table_count"], 4);
    for op in [
        json!({ "type": "delete_row", "row": 0 }),
        json!({ "type": "delete_row", "row": 9 }),
        json!({ "type": "insert_row", "at": 0 }),
        json!({ "type": "insert_column", "at": 9 }),
        json!({ "type": "set_alignment", "column": 2, "alignment": "left" }),
        json!({ "type": "set_cell", "row": 0, "column": 5, "text": "x" }),
    ] {
        let reply = edit(&mut f, 0, op.clone());
        assert_eq!(reply.code(), "INVALID_TABLE_OP", "{op}");
        assert!(!reply.content["message"].as_str().unwrap().is_empty());
    }
    let last = edit(&mut f, 2, json!({ "type": "delete_column", "column": 0 }));
    assert_eq!(last.code(), "INVALID_TABLE_OP");
    assert_eq!(f.text("n.md"), DOC);
    assert_eq!(f.revision("n.md"), 1);
}

#[test]
fn malformed_operations_are_invalid_params() {
    let mut f = fixture(WriteMode::AutoApply, &[("n.md", DOC.as_bytes())]);
    for op in [
        json!({ "type": "explode" }),
        json!({ "type": "delete_row" }),
        json!({ "type": "delete_row", "row": 1, "extra": 1 }),
        json!({ "type": "set_alignment", "column": 0, "alignment": "middle" }),
        json!({ "type": "delete_row", "row": -1 }),
    ] {
        let response = f.rpc(
            "tools/call",
            json!({ "name": "doc_edit_table", "arguments": {
                "path": "n.md", "expected_revision": 0, "table_index": 0, "op": op } }),
        );
        assert_eq!(response["error"]["code"], -32602, "{op}: {response}");
    }
}

#[test]
fn stale_revisions_and_write_modes_apply() {
    let mut f = fixture(WriteMode::AutoApply, &[("n.md", DOC.as_bytes())]);
    let op = json!({ "type": "delete_row", "row": 1 });
    assert!(!edit(&mut f, 0, op.clone()).is_error);
    let stale = f.fail(
        "doc_edit_table",
        json!({ "path": "n.md", "expected_revision": 1, "table_index": 0, "op": op }),
    );
    assert_eq!(stale.code(), "REVISION_CONFLICT");
    assert_eq!(stale.content["current_revision"], 2);

    let mut r = fixture(WriteMode::ReviewRequired, &[("n.md", DOC.as_bytes())]);
    let reply = edit(&mut r, 0, op.clone());
    assert_eq!(reply.content["status"], "pending_review");
    assert_eq!(r.text("n.md"), DOC);
    let id = r.server.proposals().next().unwrap().id;
    r.server.accept_proposal(id).unwrap();
    assert!(!r.text("n.md").contains("| 你好 | x |"));

    let mut ro = fixture(WriteMode::ReadOnly, &[("n.md", DOC.as_bytes())]);
    assert_eq!(edit(&mut ro, 0, op).code(), "WRITE_FORBIDDEN");
}
