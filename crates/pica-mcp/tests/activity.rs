//! Event metadata describes actual Agent commits, never inferred user edits.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{Fixture, fixture};
use pica_buffer::{BufferOffset, TextEdit, Timestamp, Transaction, TransactionOrigin};
use pica_mcp::{ProposalId, WriteMode};
use serde_json::{Value, json};

fn apply(f: &mut Fixture, path: &str, revision: u64, edits: Value) -> Value {
    f.ok(
        "doc_apply_edits",
        json!({"path":path,"expected_revision":revision,"edits":edits}),
    )
}

fn proposal(reply: &Value) -> ProposalId {
    assert_eq!(reply["status"], "pending_review");
    ProposalId::new(reply["proposal_id"].as_u64().unwrap())
}

#[test]
fn auto_apply_reports_the_real_client_and_post_transaction_utf8_ranges() {
    let mut f = fixture(WriteMode::AutoApply, &[("a.md", "a你🙂b\n".as_bytes())]);
    f.server.enable_live();
    let revision = f.revision("a.md");
    let outcome = apply(
        &mut f,
        "a.md",
        revision,
        json!([
            {"range":{"start":0,"end":1},"replacement":""},
            {"range":{"start":1,"end":8},"replacement":"好🙂"},
            {"range":{"start":9,"end":9},"replacement":"!"}
        ]),
    );
    assert_eq!(outcome["saved"], true);
    assert_eq!(f.text("a.md"), "好🙂b!\n");

    let changes = f.server.take_agent_changes();
    assert_eq!(changes.len(), 1);
    let change = &changes[0];
    assert_eq!(change.client(), Some("test-agent"));
    assert_eq!(change.path.as_str(), "a.md");
    let path = f.server.workspace().resolve("a.md").unwrap();
    let document = f.server.workspace().find_open(&path).unwrap();
    assert_eq!(
        change.revision,
        f.server.workspace().document(document).unwrap().revision()
    );
    assert!(change.saved);
    assert_eq!(change.save_error, None);
    assert_eq!(change.edits.len(), 3);
    assert_eq!(
        change.edits[0].after,
        BufferOffset::ZERO..BufferOffset::ZERO
    );
    assert_eq!(
        change.edits[1].before,
        BufferOffset::new(1)..BufferOffset::new(8)
    );
    assert_eq!(
        change.edits[1].after,
        BufferOffset::ZERO..BufferOffset::new(7)
    );
    assert_eq!(
        change.edits[2].after,
        BufferOffset::new(8)..BufferOffset::new(9)
    );
    assert!(matches!(
        change.origin,
        TransactionOrigin::Agent { ref client } if client == "test-agent"
    ));
}

#[test]
fn only_accepted_nonstale_review_commits_create_activity() {
    let mut f = fixture(WriteMode::ReviewRequired, &[("a.md", b"hello")]);
    f.server.enable_live();
    let revision = f.revision("a.md");
    let id = proposal(&apply(
        &mut f,
        "a.md",
        revision,
        json!([{"range":{"start":0,"end":5},"replacement":"你好🙂"}]),
    ));
    assert!(f.server.take_agent_changes().is_empty());
    f.accept(id).unwrap();
    let accepted = f.server.take_agent_changes();
    assert_eq!(accepted.len(), 1);
    assert_eq!(accepted[0].client(), Some("test-agent"));
    assert_eq!(
        accepted[0].edits[0].after,
        BufferOffset::ZERO..BufferOffset::new(10)
    );

    let revision = f.revision("a.md");
    let stale = proposal(&apply(
        &mut f,
        "a.md",
        revision,
        json!([{"range":{"start":0,"end":0},"replacement":"stale"}]),
    ));
    let path = f.server.workspace().resolve("a.md").unwrap();
    let document = f.server.workspace().find_open(&path).unwrap();
    f.server
        .workspace_mut()
        .document_mut(document)
        .unwrap()
        .commit(
            None,
            &Transaction::new(vec![TextEdit::insert(BufferOffset::ZERO, "user ")]),
            None,
            Timestamp::from_millis(1),
        )
        .unwrap();
    assert!(f.accept(stale).is_err());
    assert!(f.server.take_agent_changes().is_empty());
    f.server.reject_proposal(stale).unwrap();
    assert!(f.server.take_agent_changes().is_empty());
}

#[test]
fn headless_and_noop_writes_do_not_retain_desktop_activity() {
    let mut f = fixture(WriteMode::AutoApply, &[("a.md", b"abc")]);
    let revision = f.revision("a.md");
    apply(
        &mut f,
        "a.md",
        revision,
        json!([{"range":{"start":0,"end":0},"replacement":"x"}]),
    );
    assert!(f.server.take_agent_changes().is_empty());

    f.server.enable_live();
    let revision = f.revision("a.md");
    apply(
        &mut f,
        "a.md",
        revision,
        json!([{"range":{"start":0,"end":0},"replacement":""}]),
    );
    assert!(f.server.take_agent_changes().is_empty());
    let stale = f.fail(
        "doc_apply_edits",
        json!({"path":"a.md","expected_revision":0,"edits":[
            {"range":{"start":0,"end":0},"replacement":"bad"}
        ]}),
    );
    assert_eq!(stale.code(), "REVISION_CONFLICT");
    assert!(f.server.take_agent_changes().is_empty());
}

#[test]
fn rename_reports_each_open_referencing_document_with_its_own_ranges() {
    let mut f = fixture(
        WriteMode::AutoApply,
        &[
            ("t.md", b"# target\n"),
            ("a.md", "你[t](t.md)🙂\n".as_bytes()),
            ("b.md", b"[t](t.md)\n"),
        ],
    );
    f.server.enable_live();
    f.revision("a.md");
    f.revision("b.md");
    let outcome = f.ok(
        "doc_rename",
        json!({"from_path":"t.md","to_path":"新.md","update_links":true}),
    );
    assert_eq!(outcome["updated_documents"].as_array().unwrap().len(), 2);
    let mut changes = f.server.take_agent_changes();
    changes.sort_by(|left, right| left.path.as_str().cmp(right.path.as_str()));
    assert_eq!(changes.len(), 2);
    assert_eq!(changes[0].path.as_str(), "a.md");
    assert_eq!(changes[0].client(), Some("test-agent"));
    assert_eq!(
        changes[0].edits[0].after,
        BufferOffset::new(7)..BufferOffset::new(13)
    );
    assert_eq!(changes[1].path.as_str(), "b.md");
    assert_eq!(
        changes[1].edits[0].after,
        BufferOffset::new(4)..BufferOffset::new(10)
    );
    assert_eq!(f.text("a.md"), "你[t](新.md)🙂\n");
    assert_eq!(f.text("b.md"), "[t](新.md)\n");
}
