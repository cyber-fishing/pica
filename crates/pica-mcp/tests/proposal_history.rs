//! `proposal_get`: the author's read-only record of its own proposals (#79).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

mod common;

use common::fixture;
use pica_mcp::{ProposalId, WriteMode};
use serde_json::json;

#[test]
fn author_sees_pending_then_accepted_with_base_revision_and_hash() {
    let mut f = fixture(WriteMode::ReviewRequired, &[("笔记 🙂.md", b"# t\n")]);
    let revision = f.revision("笔记 🙂.md");
    let reply = f.ok(
        "doc_apply_edits",
        json!({ "path": "笔记 🙂.md", "expected_revision": revision,
            "edits": [{ "range": { "start": 0, "end": 1 }, "replacement": "##" }] }),
    );
    let id = reply["proposal_id"].as_u64().unwrap();

    let pending = f.ok("proposal_get", json!({ "proposal_id": id }));
    assert_eq!(pending["state"], "pending");
    assert_eq!(pending["client"], "test-agent");
    assert_eq!(pending["base_revision"], revision);
    assert_eq!(pending["freshness"], "ready");
    assert!(pending["resolved_at_ms"].is_null());
    assert!(pending["resolved_by"].is_null());
    let hash = f.server.proposals().next().unwrap().plan_hash().to_owned();
    assert_eq!(pending["plan_hash"], hash);

    f.accept(ProposalId::new(id)).unwrap();
    let done = f.ok("proposal_get", json!({ "proposal_id": id }));
    assert_eq!(done["state"], "accepted");
    assert_eq!(done["client"], "test-agent");
    assert_eq!(done["resolved_by"], json!({"kind":"human"}));
    assert_eq!(done["plan_hash"], hash);
    assert_eq!(done["outcome"]["revision"], f.revision("笔记 🙂.md"));
    assert_eq!(done["outcome"]["saved"], true);
    assert!(done["resolved_at_ms"].as_u64().unwrap() >= done["created_at_ms"].as_u64().unwrap());
    assert!(done.get("edits").is_none() && done.get("text").is_none());
}

#[test]
fn rejection_is_recorded_and_unknown_ids_are_not_found() {
    let mut f = fixture(WriteMode::ReviewRequired, &[]);
    let reply = f.ok("doc_create", json!({ "path": "n.md", "content": "x" }));
    let id = reply["proposal_id"].as_u64().unwrap();
    f.server.reject_proposal(ProposalId::new(id)).unwrap();
    let rejected = f.ok("proposal_get", json!({ "proposal_id": id }));
    assert_eq!(rejected["state"], "rejected");
    assert_eq!(rejected["resolved_by"], json!({"kind":"human"}));
    assert!(f.server.reject_proposal(ProposalId::new(id)).is_err());
    assert_eq!(f.ok("proposal_get", json!({ "proposal_id": id })), rejected);
    assert!(rejected["base_revision"].is_null());
    assert_eq!(
        f.fail("proposal_get", json!({ "proposal_id": 999 })).code(),
        "NOT_FOUND"
    );
}

#[test]
fn distinct_clients_see_only_their_own_proposals_and_freshness() {
    let mut f = fixture(
        WriteMode::ReviewRequired,
        &[("笔记.md", "原文🙂\r\n".as_bytes())],
    );
    let revision = f.revision("笔记.md");
    let first = f
        .server
        .execute_command(
            "agent-a",
            "doc_apply_edits",
            json!({
                "path": "笔记.md", "expected_revision": revision,
                "edits": [{ "range": { "start": 0, "end": 3 }, "replacement": "甲" }]
            }),
            None,
        )
        .unwrap()["proposal_id"]
        .as_u64()
        .unwrap();
    let second = f
        .server
        .execute_command(
            "agent-b",
            "doc_apply_edits",
            json!({
                "path": "笔记.md", "expected_revision": revision,
                "edits": [{ "range": { "start": 0, "end": 3 }, "replacement": "乙" }]
            }),
            None,
        )
        .unwrap()["proposal_id"]
        .as_u64()
        .unwrap();

    let hidden = f
        .server
        .execute_command(
            "agent-b",
            "proposal_get",
            json!({ "proposal_id": first }),
            None,
        )
        .unwrap_err();
    assert_eq!(hidden.code.as_str(), "NOT_FOUND");
    let own = f
        .server
        .execute_command(
            "agent-b",
            "proposal_get",
            json!({ "proposal_id": second }),
            None,
        )
        .unwrap();
    assert_eq!(own["freshness"], "ready");
    assert_eq!(own["author_principal"], "agent-b");

    f.accept(ProposalId::new(first)).unwrap();
    let done = f
        .server
        .execute_command(
            "agent-a",
            "proposal_get",
            json!({ "proposal_id": first }),
            None,
        )
        .unwrap();
    assert_eq!(done["outcome"]["saved"], true);

    let stale_before = f
        .server
        .execute_command(
            "agent-b",
            "proposal_get",
            json!({ "proposal_id": second }),
            None,
        )
        .unwrap();
    assert_eq!(stale_before["freshness"], "stale");
    assert!(f.accept(ProposalId::new(second)).is_err());
    let stale_after = f
        .server
        .execute_command(
            "agent-b",
            "proposal_get",
            json!({ "proposal_id": second }),
            None,
        )
        .unwrap();
    assert_eq!(stale_after["state"], "pending");
    assert_eq!(stale_after["last_error"]["code"], "REVISION_CONFLICT");

    f.server.reject_proposal(ProposalId::new(second)).unwrap();
    let rejected = f
        .server
        .execute_command(
            "agent-b",
            "proposal_get",
            json!({ "proposal_id": second }),
            None,
        )
        .unwrap();
    assert_eq!(rejected["state"], "rejected");
    assert_eq!(
        f.ok("doc_read", json!({"path":"笔记.md"}))["text"],
        "甲文🙂\r\n"
    );
}
