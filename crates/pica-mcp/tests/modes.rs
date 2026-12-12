//! Write modes and the human-in-the-loop proposal API.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

mod common;

use common::{Fixture, fixture};
use pica_buffer::{BufferOffset, TextEdit, Transaction};
use pica_mcp::{ErrorCode, McpError, ProposalAction, ProposalOutcome, RevisionToken, WriteMode};
use serde_json::{Value, json};

fn write_calls() -> Vec<(&'static str, Value)> {
    vec![
        (
            "doc_apply_edits",
            json!({ "path": "a.md", "expected_revision": 1,
                    "edits": [{ "range": { "start": 0, "end": 1 }, "replacement": "X" }] }),
        ),
        ("doc_create", json!({ "path": "new.md", "content": "hi" })),
        (
            "doc_rename",
            json!({ "from_path": "a.md", "to_path": "b.md" }),
        ),
    ]
}

fn root_listing(f: &Fixture) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(&f.root)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn read_only_rejects_every_write_tool() {
    let mut f = fixture(WriteMode::ReadOnly, &[("a.md", b"abc")]);
    // Non-read-only tools include doc_export's independent ArtifactWrite. Its
    // target-dependent read_only rules are covered in export.rs; this list checks
    // the document-write gate across every registered write command.
    let available = f.server.available_commands();
    for writer in [
        "doc_apply_edits",
        "doc_apply_lint_fixes",
        "doc_apply_quickfix",
        "doc_create",
        "doc_edit_section",
        "doc_edit_table",
        "doc_export",
        "doc_rename",
        "doc_update_frontmatter",
        "workspace_apply_safe_fixes",
    ] {
        assert!(available.contains(&writer), "missing command {writer}");
    }

    let mut calls = write_calls();
    calls.push((
        "doc_edit_section",
        json!({ "path": "a.md", "expected_revision": 0, "section_slug": "x",
                "mode": "append", "markdown": "t" }),
    ));
    calls.push((
        "doc_apply_quickfix",
        json!({ "path": "a.md", "expected_revision": 0, "diagnostic_code": "VMD001",
                "span": { "start": 0, "end": 1 }, "action_kind": "close_fence_at_end" }),
    ));
    calls.push((
        "doc_edit_table",
        json!({ "path": "a.md", "expected_revision": 0, "table_index": 0,
                "op": { "type": "delete_row", "row": 1 } }),
    ));
    calls.push((
        "doc_apply_lint_fixes",
        json!({ "path": "a.md", "expected_revision": 0 }),
    ));
    calls.push((
        "doc_update_frontmatter",
        json!({ "path": "a.md", "expected_revision": 0, "patch": { "title": "x" } }),
    ));
    calls.push((
        "workspace_apply_safe_fixes",
        json!({ "files": [{ "path": "a.md", "expected_revision": 0 }] }),
    ));
    for (name, args) in calls {
        let reply = f.fail(name, args);
        assert_eq!(reply.code(), "WRITE_FORBIDDEN", "{name}");
    }
    assert_eq!(root_listing(&f), ["a.md"]);
    assert_eq!(f.read("a.md"), b"abc");
    assert_eq!(f.server.proposals().count(), 0);
    assert_eq!(f.server.mode(), WriteMode::ReadOnly);
}

#[test]
fn review_required_is_the_default_mode() {
    assert_eq!(WriteMode::default(), WriteMode::ReviewRequired);
    assert_eq!(
        pica_mcp::ServerConfig::default().mode,
        WriteMode::ReviewRequired
    );
}

#[test]
fn review_required_stores_proposals_and_changes_nothing() {
    let mut f = fixture(WriteMode::ReviewRequired, &[("a.md", b"abc")]);
    let edits = f.ok("doc_apply_edits", write_calls()[0].1.clone());
    assert_eq!(edits["status"], "pending_review");
    let create = f.ok("doc_create", write_calls()[1].1.clone());
    let rename = f.ok("doc_rename", write_calls()[2].1.clone());
    assert_eq!(
        [&edits, &create, &rename].map(|reply| reply["proposal_id"].as_u64().unwrap()),
        [0, 1, 2]
    );

    assert_eq!(root_listing(&f), ["a.md"]);
    assert_eq!(f.read("a.md"), b"abc");
    let doc = f.ok("doc_read", json!({ "path": "a.md" }));
    assert_eq!(
        (
            doc["text"].as_str().unwrap(),
            doc["revision"].as_u64().unwrap()
        ),
        ("abc", 1)
    );

    let proposals: Vec<_> = f.server.proposals().cloned().collect();
    assert_eq!(proposals.len(), 3);
    assert!(
        proposals
            .iter()
            .all(|proposal| proposal.client == "test-agent")
    );
    let path = f.server.workspace().resolve("a.md").unwrap();
    assert_eq!(
        proposals[0].action,
        ProposalAction::Edits {
            path: path.clone(),
            base_revision: RevisionToken::new(1),
            edits: vec![TextEdit::replace(
                BufferOffset::new(0)..BufferOffset::new(1),
                "X"
            )],
        }
    );
    assert!(
        matches!(&proposals[1].action, ProposalAction::Create { content, .. } if content == "hi")
    );
    assert!(matches!(&proposals[2].action, ProposalAction::Rename { from, .. } if *from == path));
}

#[test]
fn accepting_applies_exactly_like_auto_apply_and_removes_the_proposal() {
    let mut f = fixture(WriteMode::ReviewRequired, &[("a.md", b"abc")]);
    let calls = write_calls();
    let ids: Vec<u64> = calls
        .iter()
        .map(|(name, args)| f.ok(name, args.clone())["proposal_id"].as_u64().unwrap())
        .collect();
    let proposal_ids: Vec<_> = f.server.proposals().map(|proposal| proposal.id).collect();
    assert_eq!(
        proposal_ids.iter().map(|id| id.get()).collect::<Vec<_>>(),
        ids
    );

    let outcome = f.accept(proposal_ids[0]).unwrap();
    assert!(
        matches!(&outcome, ProposalOutcome::Edited { revision, save_error: None, .. } if *revision > RevisionToken::new(1))
    );
    assert_eq!(f.read("a.md"), b"Xbc");
    assert_eq!(f.server.proposals().count(), 2);

    assert!(matches!(
        f.accept(proposal_ids[1]).unwrap(),
        ProposalOutcome::Created { .. }
    ));
    assert_eq!(f.read("new.md"), b"hi");

    assert!(matches!(
        f.accept(proposal_ids[2]).unwrap(),
        ProposalOutcome::Renamed { .. }
    ));
    assert_eq!(f.read("b.md"), b"Xbc");
    assert_eq!(f.server.proposals().count(), 0);
    assert_eq!(
        f.accept(proposal_ids[0]).unwrap_err(),
        McpError::ProposalNotFound(proposal_ids[0])
    );
}

#[test]
fn accepting_after_the_document_changed_conflicts_and_keeps_the_proposal() {
    let mut f = fixture(WriteMode::ReviewRequired, &[("a.md", b"abc")]);
    f.ok("doc_apply_edits", write_calls()[0].1.clone());
    let id = f.server.proposals().next().unwrap().id;

    // The user types in the editor meanwhile.
    let path = f.server.workspace().resolve("a.md").unwrap();
    let doc = f.server.workspace().find_open(&path).unwrap();
    let typing = Transaction::new(vec![TextEdit::insert(BufferOffset::new(3), "!")]);
    f.server
        .workspace_mut()
        .document_mut(doc)
        .unwrap()
        .commit(None, &typing, None, pica_buffer::Timestamp::from_millis(1))
        .unwrap();

    let error = f.accept(id).unwrap_err();
    let McpError::Apply(failure) = error else {
        panic!("expected an apply failure")
    };
    assert_eq!(failure.code, ErrorCode::RevisionConflict);
    assert_eq!(failure.extra["current_revision"], 2);
    assert_eq!(f.server.proposals().count(), 1);
    assert_eq!(f.read("a.md"), b"abc");
    let document = f.server.workspace().document(doc).unwrap();
    assert_eq!(document.text().to_string(), "abc!");
}

#[test]
fn rejecting_discards_the_proposal() {
    let mut f = fixture(WriteMode::ReviewRequired, &[("a.md", b"abc")]);
    f.ok("doc_create", write_calls()[1].1.clone());
    let id = f.server.proposals().next().unwrap().id;
    f.server.reject_proposal(id).unwrap();
    assert_eq!(f.server.proposals().count(), 0);
    assert_eq!(root_listing(&f), ["a.md"]);
    assert_eq!(
        f.server.reject_proposal(id).unwrap_err(),
        McpError::ProposalNotFound(id)
    );
}

#[test]
fn review_required_validates_before_storing() {
    let mut f = fixture(
        WriteMode::ReviewRequired,
        &[("a.md", b"abc"), ("b.md", b"")],
    );
    let stale = f.fail(
        "doc_apply_edits",
        json!({ "path": "a.md", "expected_revision": 5,
                "edits": [{ "range": { "start": 0, "end": 1 }, "replacement": "X" }] }),
    );
    assert_eq!(stale.code(), "REVISION_CONFLICT");
    assert_eq!(stale.content["current_revision"], 1);

    let invalid = f.fail(
        "doc_apply_edits",
        json!({ "path": "a.md", "expected_revision": 1,
                "edits": [{ "range": { "start": 0, "end": 99 }, "replacement": "X" }] }),
    );
    assert_eq!(invalid.code(), "INVALID_EDIT");

    assert_eq!(
        f.fail("doc_create", json!({ "path": "b.md", "content": "" }))
            .code(),
        "ALREADY_EXISTS"
    );
    assert_eq!(
        f.fail("doc_create", json!({ "path": "x.txt", "content": "" }))
            .code(),
        "INVALID_ARGUMENT"
    );
    assert_eq!(
        f.fail(
            "doc_rename",
            json!({ "from_path": "zzz.md", "to_path": "c.md" })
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
    assert_eq!(f.server.proposals().count(), 0);
}

#[test]
fn creating_over_an_open_document_needs_overwrite_and_its_revision() {
    let mut f = fixture(WriteMode::ReviewRequired, &[("a.md", b"abc")]);
    let revision = f.revision("a.md");
    let plain = f.fail("doc_create", json!({ "path": "a.md", "content": "x" }));
    assert_eq!(plain.code(), "DOCUMENT_OPEN");
    let blind = f.fail(
        "doc_create",
        json!({ "path": "a.md", "content": "x", "overwrite": true }),
    );
    assert_eq!(blind.code(), "INVALID_ARGUMENT");
    assert_eq!(f.server.proposals().count(), 0);

    // With the revision it is an ordinary whole-text edit proposal.
    let reply = f.ok(
        "doc_create",
        json!({ "path": "a.md", "content": "x", "overwrite": true,
                "expected_revision": revision }),
    );
    assert_eq!(reply["status"], "pending_review");
    let proposal = f.server.proposals().next().unwrap().clone();
    let path = f.server.workspace().resolve("a.md").unwrap();
    assert_eq!(
        proposal.action,
        ProposalAction::Edits {
            path,
            base_revision: RevisionToken::new(revision),
            edits: vec![TextEdit::replace(
                BufferOffset::new(0)..BufferOffset::new(3),
                "x"
            )],
        }
    );
    assert_eq!(f.read("a.md"), b"abc");
    f.accept(proposal.id).unwrap();
    assert_eq!(f.read("a.md"), b"x");
}

#[test]
fn unknown_commands_and_unknown_arguments_are_invalid_arguments() {
    let mut f = fixture(WriteMode::AutoApply, &[("a.md", b"x")]);
    assert_eq!(f.fail("nope", json!({})).code(), "INVALID_ARGUMENT");
    assert_eq!(
        f.fail("doc_read", json!({ "path": "a.md", "surprise": 1 }))
            .code(),
        "INVALID_ARGUMENT"
    );
    assert_eq!(f.fail("doc_read", json!({})).code(), "INVALID_ARGUMENT");
}

#[test]
fn no_registered_command_can_accept_or_reject_a_proposal() {
    let mut f = fixture(WriteMode::ReviewRequired, &[]);
    for name in f.server.available_commands() {
        // `proposal_get` is the author's read-only record; it decides nothing.
        if name == "proposal_get" {
            continue;
        }
        for word in ["proposal", "accept", "reject", "review", "approve"] {
            assert!(!name.contains(word), "{name}");
        }
    }
    assert_eq!(
        f.fail("accept_proposal", json!({ "id": 0 })).code(),
        "INVALID_ARGUMENT"
    );
}
