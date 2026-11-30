//! `doc_apply_edits` in `auto_apply` mode.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

mod common;

use common::{Fixture, fixture};
use pica_buffer::BufferOffset;
use pica_mcp::WriteMode;
use serde_json::{Value, json};

const BOM: &[u8] = b"\xEF\xBB\xBF";
const ORIGINAL: &str = "# 标题\r\n你好 🙂\r\nend\r\n";

fn bom_file() -> Vec<u8> {
    [BOM, ORIGINAL.as_bytes()].concat()
}

fn edit(f: &mut Fixture, revision: u64, edits: Value) -> common::Reply {
    f.tool(
        "doc_apply_edits",
        json!({ "path": "n.md", "expected_revision": revision, "edits": edits }),
    )
}

/// Checks that nothing changed: the file, the text and the revision token.
fn assert_unchanged(f: &mut Fixture, revision: u64) {
    assert_eq!(f.read("n.md"), bom_file());
    let doc = f.ok("doc_read", json!({ "path": "n.md" }));
    assert_eq!(doc["text"], ORIGINAL);
    assert_eq!(doc["revision"], revision);
}

#[test]
fn byte_ranges_apply_and_save_preserving_bom_and_crlf() {
    let mut f = fixture(WriteMode::AutoApply, &[("n.md", &bom_file())]);
    let revision = f.revision("n.md");
    let reply = edit(
        &mut f,
        revision,
        json!([{ "range": { "start": 10, "end": 16 }, "replacement": "世界" }]),
    );
    assert!(!reply.is_error, "{}", reply.content);
    assert_eq!(reply.content["status"], "applied");
    assert_eq!(reply.content["path"], "n.md");
    assert_eq!(reply.content["saved"], true);
    assert!(reply.content.get("save_error").is_none());
    assert_eq!(reply.content["revision"], revision + 1);

    let expected = "# 标题\r\n世界 🙂\r\nend\r\n";
    assert_eq!(f.read("n.md"), [BOM, expected.as_bytes()].concat());
    let doc = f.ok("doc_read", json!({ "path": "n.md" }));
    assert_eq!(doc["text"], expected);
    assert_eq!(doc["revision"], revision + 1);
}

#[test]
fn line_column_ranges_use_one_based_lines_and_byte_columns() {
    let mut f = fixture(WriteMode::AutoApply, &[("n.md", &bom_file())]);
    let revision = f.revision("n.md");
    let reply = edit(
        &mut f,
        revision,
        json!([{ "range": { "start": { "line": 2, "column": 0 }, "end": { "line": 2, "column": 6 } },
                 "replacement": "世界" }]),
    );
    assert!(!reply.is_error, "{}", reply.content);
    assert_eq!(
        f.ok("doc_read", json!({ "path": "n.md" }))["text"],
        "# 标题\r\n世界 🙂\r\nend\r\n"
    );
}

#[test]
fn several_edits_in_any_order_are_one_atomic_undo_step() {
    let mut f = fixture(WriteMode::AutoApply, &[("n.md", &bom_file())]);
    let revision = f.revision("n.md");
    let reply = edit(
        &mut f,
        revision,
        json!([
            { "range": { "start": { "line": 3, "column": 0 }, "end": { "line": 3, "column": 3 } }, "replacement": "END" },
            { "range": { "start": 10, "end": 16 }, "replacement": "世界" },
            { "range": { "start": 0, "end": 0 }, "replacement": "> " },
        ]),
    );
    assert_eq!(reply.content["revision"], revision + 1, "{}", reply.content);
    let expected = "> # 标题\r\n世界 🙂\r\nEND\r\n";
    assert_eq!(f.read("n.md"), [BOM, expected.as_bytes()].concat());

    let path = f.server.workspace().resolve("n.md").unwrap();
    let id = f.server.workspace().find_open(&path).unwrap();
    let document = f.server.workspace_mut().document_mut(id).unwrap();
    assert!(!document.is_dirty());
    assert!(document.undo(None).unwrap().is_some());
    assert_eq!(document.text().to_string(), ORIGINAL);
    assert!(!document.can_undo(), "the whole batch was a single step");
}

#[test]
fn revisions_increment_and_stale_ones_conflict() {
    let mut f = fixture(WriteMode::AutoApply, &[("n.md", &bom_file())]);
    let revision = f.revision("n.md");
    let first = edit(
        &mut f,
        revision,
        json!([{ "range": { "start": 0, "end": 0 }, "replacement": "a" }]),
    );
    let second = edit(
        &mut f,
        revision + 1,
        json!([{ "range": { "start": 0, "end": 0 }, "replacement": "b" }]),
    );
    assert_eq!(first.content["revision"], revision + 1);
    assert_eq!(second.content["revision"], revision + 2);
    let after = f.read("n.md");

    let stale = edit(
        &mut f,
        revision,
        json!([{ "range": { "start": 0, "end": 0 }, "replacement": "c" }]),
    );
    assert_eq!(stale.code(), "REVISION_CONFLICT");
    assert_eq!(stale.content["current_revision"], revision + 2);
    assert_eq!(f.read("n.md"), after);
    let doc = f.ok("doc_read", json!({ "path": "n.md" }));
    assert_eq!(doc["text"], format!("ba{ORIGINAL}"));
}

#[test]
fn missing_expected_revision_is_invalid_params() {
    let mut f = fixture(WriteMode::AutoApply, &[("n.md", &bom_file())]);
    let response = f.rpc(
        "tools/call",
        json!({ "name": "doc_apply_edits", "arguments": {
            "path": "n.md", "edits": [{ "range": { "start": 0, "end": 0 }, "replacement": "x" }] } }),
    );
    assert_eq!(response["error"]["code"], -32602);
    assert_unchanged(&mut f, 1);
}

#[test]
fn malformed_edit_arguments_are_invalid_params() {
    let mut f = fixture(WriteMode::AutoApply, &[("n.md", &bom_file())]);
    for edits in [
        json!([]),
        json!([{ "range": { "start": 0, "end": 0 } }]),
        json!([{ "range": { "start": 0 }, "replacement": "" }]),
        json!([{ "range": { "start": -1, "end": 0 }, "replacement": "" }]),
        json!([{ "range": { "start": 0, "end": { "line": 1, "column": 0 } }, "replacement": "" }]),
        json!([{ "range": { "start": 0, "end": 0, "extra": 1 }, "replacement": "" }]),
        json!([{ "range": { "start": 0, "end": 0 }, "replacement": "", "extra": 1 }]),
    ] {
        let response = f.rpc(
            "tools/call",
            json!({ "name": "doc_apply_edits",
                    "arguments": { "path": "n.md", "expected_revision": 0, "edits": edits } }),
        );
        assert_eq!(response["error"]["code"], -32602, "{edits}");
    }
    assert_unchanged(&mut f, 1);
}

#[test]
fn invalid_edits_change_nothing() {
    let mut f = fixture(WriteMode::AutoApply, &[("n.md", &bom_file())]);
    let revision = f.revision("n.md");
    let cases = [
        // overlapping
        json!([{ "range": { "start": 0, "end": 4 }, "replacement": "x" },
               { "range": { "start": 2, "end": 6 }, "replacement": "y" }]),
        // splits the three-byte character 标 (bytes 2..5)
        json!([{ "range": { "start": 3, "end": 5 }, "replacement": "x" }]),
        // splits the four-byte emoji
        json!([{ "range": { "start": 17, "end": 19 }, "replacement": "x" }]),
        // out of bounds
        json!([{ "range": { "start": 0, "end": 9999 }, "replacement": "x" }]),
        // inverted
        json!([{ "range": { "start": 5, "end": 2 }, "replacement": "x" }]),
        // one good edit does not rescue a bad one
        json!([{ "range": { "start": 0, "end": 0 }, "replacement": "ok" },
               { "range": { "start": 3, "end": 4 }, "replacement": "x" }]),
        // line/column: line 0, missing line, column inside the terminator, column splitting a character
        json!([{ "range": { "start": { "line": 0, "column": 0 }, "end": { "line": 1, "column": 0 } }, "replacement": "x" }]),
        json!([{ "range": { "start": { "line": 9, "column": 0 }, "end": { "line": 9, "column": 0 } }, "replacement": "x" }]),
        json!([{ "range": { "start": { "line": 1, "column": 0 }, "end": { "line": 1, "column": 9 } }, "replacement": "x" }]),
        json!([{ "range": { "start": { "line": 1, "column": 3 }, "end": { "line": 1, "column": 4 } }, "replacement": "x" }]),
    ];
    for edits in cases {
        let reply = edit(&mut f, revision, edits.clone());
        assert_eq!(reply.code(), "INVALID_EDIT", "{edits}");
        assert_unchanged(&mut f, revision);
    }
}

#[test]
fn same_offset_insertions_keep_their_order() {
    let mut f = fixture(WriteMode::AutoApply, &[("n.md", b"ab")]);
    let revision = f.revision("n.md");
    let reply = f.tool(
        "doc_apply_edits",
        json!({ "path": "n.md", "expected_revision": revision, "edits": [
            { "range": { "start": 1, "end": 1 }, "replacement": "1" },
            { "range": { "start": 1, "end": 1 }, "replacement": "2" } ] }),
    );
    assert!(!reply.is_error, "{}", reply.content);
    assert_eq!(f.read("n.md"), b"a12b");
}

#[test]
fn editing_a_missing_or_unreadable_document_fails_cleanly() {
    let mut f = fixture(WriteMode::AutoApply, &[("bad.md", &[0xff, 0xfe, 0x00])]);
    let missing = f.fail(
        "doc_apply_edits",
        json!({ "path": "nope.md", "expected_revision": 0,
                "edits": [{ "range": { "start": 0, "end": 0 }, "replacement": "x" }] }),
    );
    assert_eq!(missing.code(), "NOT_FOUND");
    let binary = f.fail(
        "doc_apply_edits",
        json!({ "path": "bad.md", "expected_revision": 0,
                "edits": [{ "range": { "start": 0, "end": 0 }, "replacement": "x" }] }),
    );
    assert_eq!(binary.code(), "IO_ERROR");
}

#[cfg(unix)]
#[test]
fn a_failed_save_is_a_success_with_the_commit_kept_in_memory() {
    let mut f = fixture(WriteMode::AutoApply, &[("n.md", b"abc")]);
    f.server.enable_live();
    let revision = f.revision("n.md");
    // A read-only directory: the atomic save cannot create its temporary file.
    use std::os::unix::fs::PermissionsExt;
    let root = f.root.clone();
    let set_mode = |mode| {
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    set_mode(0o555);
    let reply = f.ok(
        "doc_apply_edits",
        json!({ "path": "n.md", "expected_revision": revision,
                "edits": [{ "range": { "start": 0, "end": 0 }, "replacement": "x" }] }),
    );
    set_mode(0o755);
    assert_eq!(reply["status"], "applied");
    assert_eq!(reply["revision"], revision + 1);
    assert_eq!(reply["saved"], false);
    assert_eq!(reply["save_error"]["code"], "IO_ERROR");
    assert!(reply["save_error"]["message"].is_string());
    assert_eq!(f.read("n.md"), b"abc", "the file is untouched");
    let path = f.server.workspace().resolve("n.md").unwrap();
    let id = f.server.workspace().find_open(&path).unwrap();
    let document = f.server.workspace().document(id).unwrap();
    assert!(document.is_dirty());
    assert_eq!(document.text().to_string(), "xabc");
    assert_eq!(f.revision("n.md"), revision + 1, "the new token is stable");
    let activity = f.server.take_agent_changes();
    assert_eq!(activity.len(), 1);
    assert_eq!(activity[0].client(), Some("test-agent"));
    assert!(!activity[0].saved);
    assert!(
        activity[0]
            .save_error
            .as_deref()
            .is_some_and(|error| error.starts_with("IO_ERROR:"))
    );
    assert_eq!(
        activity[0].edits[0].after,
        BufferOffset::ZERO..BufferOffset::new(1)
    );
}
