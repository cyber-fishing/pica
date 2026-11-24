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
fn doc_create_overwrite_rules() {
    let mut f = fixture(WriteMode::AutoApply, &[("a.md", b"old"), ("b.md", b"open")]);
    assert_eq!(
        f.fail("doc_create", json!({ "path": "a.md", "content": "new" }))
            .code(),
        "ALREADY_EXISTS"
    );
    assert_eq!(f.read("a.md"), b"old");

    f.ok(
        "doc_create",
        json!({ "path": "a.md", "content": "new", "overwrite": true }),
    );
    assert_eq!(f.read("a.md"), b"new");

    f.revision("b.md");
    for overwrite in [false, true] {
        let reply = f.fail(
            "doc_create",
            json!({ "path": "b.md", "content": "x", "overwrite": overwrite }),
        );
        assert_eq!(reply.code(), "DOCUMENT_OPEN");
    }
    assert_eq!(f.read("b.md"), b"open");

    std::fs::create_dir(f.root.join("dir.md")).unwrap();
    let reply = f.fail(
        "doc_create",
        json!({ "path": "dir.md", "content": "x", "overwrite": true }),
    );
    assert_eq!(reply.code(), "INVALID_PATH");
}

#[test]
fn doc_rename_moves_the_file_and_open_documents_follow() {
    let mut f = fixture(WriteMode::AutoApply, &[("old.md", b"abc")]);
    f.ok(
        "doc_apply_edits",
        json!({ "path": "old.md", "expected_revision": 0,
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
        ("abcd", 1)
    );
    assert_eq!(
        f.fail("doc_read", json!({ "path": "old.md" })).code(),
        "NOT_FOUND"
    );

    let edit = f.ok(
        "doc_apply_edits",
        json!({ "path": "moved/新名字.md", "expected_revision": 1,
                "edits": [{ "range": { "start": 0, "end": 0 }, "replacement": ">" }] }),
    );
    assert_eq!(edit["revision"], 2);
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
