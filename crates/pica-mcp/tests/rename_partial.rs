//! `doc_rename` plan completeness and partial-apply state (#127).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

mod common;

use common::fixture;
use pica_mcp::WriteMode;
use serde_json::json;

#[test]
fn unreadable_markdown_refuses_the_plan_unless_explicitly_allowed() {
    let mut f = fixture(
        WriteMode::ReviewRequired,
        &[
            ("目标.md", b"# t\n"),
            ("ref.md", b"[t](%E7%9B%AE%E6%A0%87.md)\n"),
            ("bad.md", &[0xff, 0xfe, b'x']),
        ],
    );
    let refusal = f.fail(
        "doc_rename",
        json!({ "from_path": "目标.md", "to_path": "新.md" }),
    );
    assert_eq!(refusal.code(), "INVALID_ARGUMENT");
    assert_eq!(f.server.proposals().count(), 0);
    assert!(f.root.join("目标.md").exists());

    let reply = f.ok(
        "doc_rename",
        json!({ "from_path": "目标.md", "to_path": "新.md", "allow_incomplete": true }),
    );
    assert_eq!(reply["status"], "pending_review");
    let manifest = f.server.review_manifests().remove(0);
    assert_eq!(manifest.skipped, ["bad.md"]);
}

#[cfg(unix)]
#[test]
fn partial_accept_reports_each_file_and_requeues_only_the_failed_updates() {
    use std::os::unix::fs::PermissionsExt;

    let mut f = fixture(
        WriteMode::ReviewRequired,
        &[
            ("t.md", b"# t\n"),
            ("a/one.md", b"[t](../t.md)\n"),
            ("b/two 🙂.md", b"[t](../t.md)\r\n"),
        ],
    );
    f.ok(
        "doc_rename",
        json!({ "from_path": "t.md", "to_path": "新.md" }),
    );
    let id = f.server.proposals().next().unwrap().id;
    let locked = f.root.join("b");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();
    let outcome = f.accept(id);
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    let outcome = outcome.unwrap();

    let pica_mcp::ProposalOutcome::Renamed {
        updates,
        remaining,
        retry,
        ..
    } = &outcome
    else {
        panic!("expected a rename outcome")
    };
    assert!(remaining.is_some());
    assert_eq!(updates.len(), 2);
    assert!(updates[0].apply_error.is_none());
    assert!(updates[1].apply_error.is_some());
    assert_eq!(updates[1].path.as_str(), "b/two 🙂.md");
    let value = f.server.proposals().next().map(|p| p.id);
    assert_eq!(value, *retry);
    assert_eq!(f.server.proposals().count(), 1);
    assert!(f.root.join("新.md").exists());
    assert_eq!(f.read("a/one.md"), "[t](../新.md)\n".as_bytes());
    assert_eq!(f.read("b/two 🙂.md"), b"[t](../t.md)\r\n");

    // Accepting the queued remainder retries only the failed file.
    let retry = retry.unwrap();
    let outcome = f.accept(retry).unwrap();
    let pica_mcp::ProposalOutcome::Renamed {
        updates, remaining, ..
    } = outcome
    else {
        panic!("expected a rename outcome")
    };
    assert!(remaining.is_none());
    assert_eq!(updates.len(), 1);
    assert!(updates[0].apply_error.is_none());
    assert_eq!(f.read("b/two 🙂.md"), "[t](../新.md)\r\n".as_bytes());
    assert_eq!(f.server.proposals().count(), 0);
}

#[test]
fn stopping_live_reference_planning_leaves_the_entry_and_its_links_unchanged() {
    use pica_mcp::LiveMessage;
    use pica_workspace::{ScanCancel, ScanProgress};

    let mut f = fixture(
        WriteMode::AutoApply,
        &[("a.md", b"# A\n"), ("b.md", b"[a](a.md)\n")],
    );
    f.server.enable_live();
    f.server
        .handle_live_message(
            3,
            &json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": { "protocolVersion": "2025-06-18" },
            })
            .to_string(),
        )
        .unwrap();
    let request = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": { "name": "doc_rename", "arguments": { "from_path": "a.md", "to_path": "moved.md" } },
    });
    let LiveMessage::Rename(rename) = f
        .server
        .handle_live_message_deferred(3, &request.to_string())
    else {
        panic!("the reference scan must run off the foreground");
    };
    let cancel = ScanCancel::new();
    let plan = rename.run(&cancel, |stage| {
        if matches!(stage, ScanProgress::Files { done: 1, .. }) {
            cancel.cancel();
        }
    });
    assert!(cancel.is_cancelled());
    let response: serde_json::Value = serde_json::from_str(&plan.cancel()).unwrap();
    assert_eq!(response["id"], 2);
    assert_eq!(response["result"]["isError"], true);
    assert!(response.to_string().contains("CANCELLED"));
    assert_eq!(f.read("a.md"), b"# A\n");
    assert_eq!(f.read("b.md"), b"[a](a.md)\n");
    assert!(!f.root.join("moved.md").exists());
}
