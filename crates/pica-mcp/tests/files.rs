//! `doc_create` and `doc_rename` in `auto_apply` mode.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

mod common;

use common::fixture;
use pica_mcp::WriteMode;
use serde_json::json;

#[test]
fn doc_create_writes_exact_bytes_and_parent_directories() {
    let mut f = fixture(WriteMode::AutoApply, &[]);
    let content = "\u{FEFF}# 新建\r\n内容 🙂\r\n";
    let reply = f.ok(
        "doc_create",
        json!({ "path": "deep/er/新建.markdown", "content": content }),
    );
    assert_eq!(
        reply,
        json!({ "status": "applied", "path": "deep/er/新建.markdown" })
    );

    assert_eq!(f.read("deep/er/新建.markdown"), content.as_bytes());
    assert_eq!(
        f.ok("doc_read", json!({ "path": "deep/er/新建.markdown" }))["text"],
        "# 新建\r\n内容 🙂\r\n"
    );
}

#[test]
fn doc_create_rejects_non_markdown_paths() {
    let mut f = fixture(WriteMode::AutoApply, &[]);
    for path in ["a.txt", "a", "a.md.bak", ".md"] {
        assert_eq!(
            f.fail("doc_create", json!({ "path": path, "content": "x" }))
                .code(),
            "INVALID_ARGUMENT",
            "{path}"
        );
    }
    assert_eq!(std::fs::read_dir(&f.root).unwrap().count(), 0);
}

#[test]
fn doc_create_overwrite_is_a_revision_checked_whole_text_replacement() {
    let mut f = fixture(WriteMode::AutoApply, &[("a.md", b"old"), ("b.md", b"open")]);
    assert_eq!(
        f.fail("doc_create", json!({ "path": "a.md", "content": "new" }))
            .code(),
        "ALREADY_EXISTS"
    );
    // Overwriting without the revision the agent read is refused outright.
    let blind = f.fail(
        "doc_create",
        json!({ "path": "a.md", "content": "new", "overwrite": true }),
    );
    assert_eq!(blind.code(), "INVALID_ARGUMENT");
    assert_eq!(f.read("a.md"), b"old");

    let revision = f.revision("a.md");
    let stale = f.fail(
        "doc_create",
        json!({ "path": "a.md", "content": "new", "overwrite": true,
                "expected_revision": revision + 100 }),
    );
    assert_eq!(stale.code(), "REVISION_CONFLICT");
    assert_eq!(f.read("a.md"), b"old");

    let reply = f.ok(
        "doc_create",
        json!({ "path": "a.md", "content": "新 🙂", "overwrite": true,
                "expected_revision": revision }),
    );
    assert_eq!(reply["status"], "applied");
    assert_eq!(reply["revision"], revision + 1);
    assert_eq!(reply["saved"], true);
    assert_eq!(f.read("a.md"), "新 🙂".as_bytes());
    assert_eq!(f.undo("a.md"), "old", "one undoable transaction");

    // An open document is replaced through the same path; creating it anew
    // is still refused.
    let open = f.revision("b.md");
    assert_eq!(
        f.fail("doc_create", json!({ "path": "b.md", "content": "x" }))
            .code(),
        "DOCUMENT_OPEN"
    );
    f.ok(
        "doc_create",
        json!({ "path": "b.md", "content": "x", "overwrite": true, "expected_revision": open }),
    );
    assert_eq!(f.read("b.md"), b"x");

    // overwrite is irrelevant for a file that does not exist yet.
    f.ok(
        "doc_create",
        json!({ "path": "fresh.md", "content": "f", "overwrite": true }),
    );
    assert_eq!(f.read("fresh.md"), b"f");

    std::fs::create_dir(f.root.join("dir.md")).unwrap();
    let reply = f.fail(
        "doc_create",
        json!({ "path": "dir.md", "content": "x", "overwrite": true, "expected_revision": 1 }),
    );
    assert_eq!(reply.code(), "INVALID_PATH");
}

#[test]
fn doc_rename_moves_the_file_and_open_documents_follow() {
    let mut f = fixture(WriteMode::AutoApply, &[("old.md", b"abc")]);
    f.ok(
        "doc_apply_edits",
        json!({ "path": "old.md", "expected_revision": 1,
                "edits": [{ "range": { "start": 3, "end": 3 }, "replacement": "d" }] }),
    );
    let reply = f.ok(
        "doc_rename",
        json!({ "from_path": "old.md", "to_path": "moved/新名字.md" }),
    );
    assert_eq!(
        reply,
        json!({ "status": "applied", "from": "old.md", "to": "moved/新名字.md" })
    );
    assert!(!f.root.join("old.md").exists());
    assert_eq!(f.read("moved/新名字.md"), b"abcd");

    let doc = f.ok("doc_read", json!({ "path": "moved/新名字.md" }));
    assert_eq!(
        (
            doc["text"].as_str().unwrap(),
            doc["revision"].as_u64().unwrap()
        ),
        ("abcd", 2)
    );
    assert_eq!(
        f.fail("doc_read", json!({ "path": "old.md" })).code(),
        "NOT_FOUND"
    );

    let edit = f.ok(
        "doc_apply_edits",
        json!({ "path": "moved/新名字.md", "expected_revision": 2,
                "edits": [{ "range": { "start": 0, "end": 0 }, "replacement": ">" }] }),
    );
    assert_eq!(edit["revision"], 3);
    assert_eq!(f.read("moved/新名字.md"), b">abcd");
}

#[test]
fn doc_rename_failures() {
    let mut f = fixture(WriteMode::AutoApply, &[("a.md", b"a"), ("b.md", b"b")]);
    assert_eq!(
        f.fail(
            "doc_rename",
            json!({ "from_path": "none.md", "to_path": "c.md" })
        )
        .code(),
        "NOT_FOUND"
    );
    assert_eq!(
        f.fail(
            "doc_rename",
            json!({ "from_path": "a.md", "to_path": "b.md" })
        )
        .code(),
        "ALREADY_EXISTS"
    );
    assert_eq!(
        f.fail(
            "doc_rename",
            json!({ "from_path": "a.md", "to_path": "a.md" })
        )
        .code(),
        "ALREADY_EXISTS"
    );
    assert_eq!(
        f.fail(
            "doc_rename",
            json!({ "from_path": "a.md", "to_path": "a.txt" })
        )
        .code(),
        "INVALID_ARGUMENT"
    );
    assert_eq!(f.read("a.md"), b"a");
    assert_eq!(f.read("b.md"), b"b");
}
