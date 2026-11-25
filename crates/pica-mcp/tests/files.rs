//! `doc_create` and `doc_rename` in `auto_apply` mode.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

mod common;

use common::fixture;
use pica_mcp::{ProposalAction, WriteMode};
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

#[test]
fn doc_rename_updates_incoming_and_moved_document_outgoing_links_by_default() {
    let mut f = fixture(
        WriteMode::AutoApply,
        &[
            ("notes/a.md", "[B](../dir/b.md)\n".as_bytes()),
            ("dir/b.md", "[A](../notes/a.md?keep=%31#part)\n".as_bytes()),
        ],
    );
    let reply = f.ok(
        "doc_rename",
        json!({ "from_path": "notes/a.md", "to_path": "new.md" }),
    );
    assert_eq!(reply["status"], "applied");
    assert_eq!(f.read("new.md"), "[B](dir/b.md)\n".as_bytes());
    assert_eq!(
        f.read("dir/b.md"),
        "[A](../new.md?keep=%31#part)\n".as_bytes()
    );
    let updates = reply["updated_documents"].as_array().unwrap();
    assert_eq!(updates.len(), 2);
    assert!(updates.iter().all(|update| update["saved"] == true));
    let source = updates
        .iter()
        .find(|update| update["path"] == "new.md")
        .unwrap();
    assert!(source["revision"].as_u64().is_some());
    let disk = updates
        .iter()
        .find(|update| update["path"] == "dir/b.md")
        .unwrap();
    assert!(disk["revision"].is_null());
}

#[test]
fn doc_rename_can_explicitly_leave_links_untouched() {
    let mut f = fixture(
        WriteMode::AutoApply,
        &[("a.md", b"a"), ("b.md", b"[A](a.md)\n")],
    );
    let reply = f.ok(
        "doc_rename",
        json!({ "from_path": "a.md", "to_path": "new.md", "update_links": false }),
    );
    assert_eq!(reply.get("updated_documents"), None);
    assert_eq!(f.read("b.md"), b"[A](a.md)\n");
}

#[test]
fn review_rename_contains_all_edits_and_stale_open_references_conflict_safely() {
    let mut f = fixture(
        WriteMode::ReviewRequired,
        &[("a.md", b"[B](b.md)\n"), ("b.md", b"# B\n")],
    );
    let reference_revision = f.revision("a.md");
    let reply = f.ok(
        "doc_rename",
        json!({ "from_path": "b.md", "to_path": "dir/new.md" }),
    );
    assert_eq!(reply["status"], "pending_review");
    let proposal = f.server.proposals().next().unwrap().clone();
    let ProposalAction::Rename {
        references: Some(plan),
        ..
    } = &proposal.action
    else {
        panic!("rename must carry its complete reference plan")
    };
    assert_eq!(plan.updates().len(), 1);
    assert_eq!(plan.updates()[0].path.as_str(), "a.md");

    // The user types in the referencing open document while review is pending.
    let path = f.server.workspace().resolve("a.md").unwrap();
    let id = f.server.workspace().find_open(&path).unwrap();
    let transaction = pica_buffer::Transaction::new(vec![pica_buffer::TextEdit::insert(
        pica_buffer::BufferOffset::ZERO,
        "user ",
    )]);
    f.server
        .workspace_mut()
        .document_mut(id)
        .unwrap()
        .commit(
            None,
            &transaction,
            None,
            pica_buffer::Timestamp::from_millis(1),
        )
        .unwrap();
    let error = f.server.accept_proposal(proposal.id).unwrap_err();
    let pica_mcp::McpError::Apply(failure) = error else {
        panic!("expected an apply failure")
    };
    assert_eq!(failure.code, pica_mcp::ErrorCode::RevisionConflict);
    assert!(failure.extra["current_revision"].as_u64().unwrap() > reference_revision);
    assert!(!failure.message.contains("expected 0"));
    assert!(!f.root.join("dir/new.md").exists());
    assert!(f.root.join("b.md").exists());
    assert_eq!(f.server.proposals().count(), 1);
    assert_eq!(f.text("a.md"), "user [B](b.md)\n");
}

#[test]
fn accepted_reference_updates_return_new_tokens_and_one_undo_step() {
    let mut f = fixture(
        WriteMode::ReviewRequired,
        &[("a.md", b"[B](b.md)\n"), ("b.md", b"# B\n")],
    );
    let old = f.revision("a.md");
    let reply = f.ok(
        "doc_rename",
        json!({ "from_path": "b.md", "to_path": "new.md" }),
    );
    assert_eq!(reply["status"], "pending_review");
    let id = f.server.proposals().next().unwrap().id;
    let outcome = f.server.accept_proposal(id).unwrap();
    let pica_mcp::ProposalOutcome::Renamed { updates, .. } = outcome else {
        panic!("expected rename outcome")
    };
    assert_eq!(updates.len(), 1);
    assert_eq!(updates[0].path.as_str(), "a.md");
    assert!(updates[0].revision.unwrap().get() > old);
    assert!(updates[0].save_error.is_none());
    assert_eq!(f.read("a.md"), b"[B](new.md)\n");
    assert_eq!(f.undo("a.md"), "[B](b.md)\n");
}
