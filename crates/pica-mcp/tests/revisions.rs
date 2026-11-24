//! Revision tokens, unsaved commits and CRLF-safe offsets: the reviewer's
//! reproductions as regression tests.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

mod common;

use common::fixture;
use pica_mcp::{ErrorCode, McpError, ProposalOutcome, WriteMode};
use serde_json::json;

fn edit_call(path: &str, revision: u64, at: usize, replacement: &str) -> serde_json::Value {
    json!({ "path": path, "expected_revision": revision,
            "edits": [{ "range": { "start": at, "end": at }, "replacement": replacement }] })
}

#[test]
fn accepting_after_the_file_changed_and_the_host_closed_the_document_conflicts() {
    let mut f = fixture(
        WriteMode::ReviewRequired,
        &[("a.md", b"# A\n\nhello world\n")],
    );
    let revision = f.revision("a.md");
    let reply = f.ok(
        "doc_apply_edits",
        json!({ "path": "a.md", "expected_revision": revision,
                "edits": [{ "range": { "start": 5, "end": 10 }, "replacement": "bye" }] }),
    );
    assert_eq!(reply["status"], "pending_review");

    // The file changes outside, and the host closes the document (tab closed).
    let outside = "# Important\n\nDo not touch\n";
    std::fs::write(f.root.join("a.md"), outside).unwrap();
    let ids: Vec<_> = f
        .server
        .workspace()
        .open_documents()
        .map(|(id, _)| id)
        .collect();
    for id in ids {
        f.server.workspace_mut().close_document(id);
    }
    let pending = f.server.proposals().next().unwrap().id;
    let McpError::Apply(failure) = f.server.accept_proposal(pending).unwrap_err() else {
        panic!("expected an apply failure")
    };
    assert_eq!(failure.code, ErrorCode::RevisionConflict);
    assert_eq!(f.read("a.md"), outside.as_bytes(), "the disk is untouched");
    assert_eq!(
        f.server.proposals().count(),
        1,
        "the proposal stays pending"
    );
}

#[test]
fn accepting_after_an_outside_change_with_the_document_still_open_conflicts() {
    let mut f = fixture(
        WriteMode::ReviewRequired,
        &[("a.md", b"# A\n\nhello world\n")],
    );
    let revision = f.revision("a.md");
    f.ok("doc_apply_edits", edit_call("a.md", revision, 0, "x"));
    std::fs::write(f.root.join("a.md"), "# Other\n\nlonger content here\n").unwrap();
    let pending = f.server.proposals().next().unwrap().id;
    let McpError::Apply(failure) = f.server.accept_proposal(pending).unwrap_err() else {
        panic!("expected an apply failure")
    };
    assert_eq!(failure.code, ErrorCode::RevisionConflict);
    assert_eq!(f.read("a.md"), b"# Other\n\nlonger content here\n");
}

#[test]
fn a_path_rebound_by_rename_and_create_does_not_accept_old_revisions() {
    let mut f = fixture(WriteMode::AutoApply, &[("a.md", b"# A\n\nhello world\n")]);
    let old = f.revision("a.md");
    f.ok(
        "doc_rename",
        json!({ "from_path": "a.md", "to_path": "b.md" }),
    );
    f.ok(
        "doc_create",
        json!({ "path": "a.md", "content": "# Other\n\nprecious data\n" }),
    );
    let stale = f.fail(
        "doc_apply_edits",
        json!({ "path": "a.md", "expected_revision": old,
                "edits": [{ "range": { "start": 5, "end": 10 }, "replacement": "bye" }] }),
    );
    assert_eq!(stale.code(), "REVISION_CONFLICT");
    assert_eq!(f.read("a.md"), b"# Other\n\nprecious data\n");
    assert_eq!(f.read("b.md"), b"# A\n\nhello world\n");
    // The renamed document kept its revision: it is the same document.
    let moved = f.revision("b.md");
    assert_eq!(moved, old);
    f.ok("doc_apply_edits", edit_call("b.md", moved, 0, ">"));
}

#[test]
fn the_same_scenario_through_the_review_queue() {
    let mut f = fixture(
        WriteMode::ReviewRequired,
        &[("a.md", b"# A\n\nhello world\n")],
    );
    let old = f.revision("a.md");
    f.ok("doc_apply_edits", edit_call("a.md", old, 0, "x"));
    f.ok(
        "doc_rename",
        json!({ "from_path": "a.md", "to_path": "b.md" }),
    );
    let ids: Vec<_> = f.server.proposals().map(|p| p.id).collect();
    f.server.accept_proposal(ids[1]).unwrap(); // the rename
    f.ok(
        "doc_create",
        json!({ "path": "a.md", "content": "# Other\n\nprecious data\n" }),
    );
    let create = f.server.proposals().last().unwrap().id;
    f.server.accept_proposal(create).unwrap();

    let McpError::Apply(failure) = f.server.accept_proposal(ids[0]).unwrap_err() else {
        panic!("expected an apply failure")
    };
    assert_eq!(failure.code, ErrorCode::RevisionConflict);
    assert_eq!(f.read("a.md"), b"# Other\n\nprecious data\n");
}

#[test]
fn tokens_strictly_increase_across_edit_reload_and_reopen() {
    let mut f = fixture(
        WriteMode::AutoApply,
        &[("a.md", b"# A\n"), ("b.md", b"# B\n")],
    );
    let mut seen = vec![f.revision("a.md")];
    seen.push(f.revision("b.md"));
    assert_eq!(f.revision("a.md"), seen[0], "stable while unchanged");
    let edited = f.ok("doc_apply_edits", edit_call("a.md", seen[0], 0, "x"));
    seen.push(edited["revision"].as_u64().unwrap());
    std::fs::write(f.root.join("a.md"), "# reloaded, different length\n").unwrap();
    seen.push(f.revision("a.md")); // reload
    let ids: Vec<_> = f
        .server
        .workspace()
        .open_documents()
        .map(|(id, _)| id)
        .collect();
    for id in ids {
        f.server.workspace_mut().close_document(id);
    }
    seen.push(f.revision("a.md")); // reopen
    seen.push(f.revision("b.md"));
    assert!(
        seen.windows(2).all(|pair| pair[0] < pair[1]),
        "not strictly increasing: {seen:?}"
    );
    assert_eq!(seen[0], 1);
}

#[cfg(unix)]
#[test]
fn a_commit_whose_save_fails_stands_and_the_proposal_is_consumed() {
    use std::os::unix::fs::PermissionsExt;
    let mut f = fixture(WriteMode::ReviewRequired, &[("a.md", b"# A\n\nhello\n")]);
    let revision = f.revision("a.md");
    f.ok(
        "doc_apply_edits",
        json!({ "path": "a.md", "expected_revision": revision,
                "edits": [{ "range": { "start": 0, "end": 3 }, "replacement": "# Z" }] }),
    );
    let file = f.root.join("a.md");
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o444)).unwrap();
    let pending = f.server.proposals().next().unwrap().id;

    let outcome = f.server.accept_proposal(pending).unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    let ProposalOutcome::Edited {
        revision: after,
        save_error,
        ..
    } = outcome
    else {
        panic!("expected an edit outcome")
    };
    assert!(after.get() > revision);
    assert_eq!(save_error.unwrap().code, ErrorCode::ReadOnlyFile);
    assert_eq!(f.server.proposals().count(), 0, "the proposal is consumed");
    assert_eq!(f.read("a.md"), b"# A\n\nhello\n", "the file is untouched");
    assert_eq!(
        f.text("a.md"),
        "# Z\n\nhello\n",
        "the commit stands in memory"
    );
    assert_eq!(f.revision("a.md"), after.get());
    assert_eq!(
        f.server.accept_proposal(pending).unwrap_err(),
        McpError::ProposalNotFound(pending)
    );
}

#[cfg(unix)]
#[test]
fn an_unsaved_apply_is_reported_to_the_agent_in_auto_apply_mode() {
    use std::os::unix::fs::PermissionsExt;
    let mut f = fixture(WriteMode::AutoApply, &[("a.md", b"abc")]);
    let revision = f.revision("a.md");
    let file = f.root.join("a.md");
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o444)).unwrap();
    let reply = f.ok("doc_apply_edits", edit_call("a.md", revision, 0, "x"));
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(reply["status"], "applied");
    assert_eq!(reply["saved"], false);
    assert_eq!(reply["save_error"]["code"], "READ_ONLY_FILE");
    assert_eq!(reply["revision"], revision + 1);
    // The next edit builds on the unsaved text; a later save succeeds.
    let next = f.ok("doc_apply_edits", edit_call("a.md", revision + 1, 0, "y"));
    assert_eq!(next["saved"], true);
    assert_eq!(f.read("a.md"), b"yxabc");
}

#[test]
fn offsets_between_cr_and_lf_are_invalid() {
    let mut f = fixture(
        WriteMode::AutoApply,
        &[("a.md", "你好\r\n😀x\n".as_bytes())],
    );
    let revision = f.revision("a.md");
    let before = f.read("a.md");
    // Bytes: 你好 = 0..6, CR = 6, LF = 7, 😀 = 8..12, x = 12, LF = 13.
    for range in [
        json!({ "start": 7, "end": 7 }),
        json!({ "start": 6, "end": 7 }),
        json!({ "start": 7, "end": 8 }),
        json!({ "start": 0, "end": 7 }),
    ] {
        let reply = f.fail(
            "doc_apply_edits",
            json!({ "path": "a.md", "expected_revision": revision,
                    "edits": [{ "range": range, "replacement": "Z" }] }),
        );
        assert_eq!(reply.code(), "INVALID_EDIT", "{range}");
    }
    assert_eq!(f.read("a.md"), before);
    // Either side of the pair, and plain LF, stay fine.
    let ok = f.ok(
        "doc_apply_edits",
        json!({ "path": "a.md", "expected_revision": revision,
                "edits": [{ "range": { "start": 6, "end": 6 }, "replacement": "!" },
                          { "range": { "start": 8, "end": 8 }, "replacement": "?" },
                          { "range": { "start": 13, "end": 13 }, "replacement": "#" }] }),
    );
    assert_eq!(ok["saved"], true);
    assert_eq!(f.read("a.md"), "你好!\r\n?😀x#\n".as_bytes());
}
