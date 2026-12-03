//! Whole-workspace diagnostics and safe fixes through the public MCP boundary.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{Fixture, fixture};
use pica_buffer::{BufferOffset, TextEdit, Timestamp, Transaction};
use pica_mcp::{LiveMessage, WriteMode};
use serde_json::{Value, json};

const FENCE: &str = "# 标题\r\n\r\n```rust\r\nlet x = 1;\r\n";

fn scan(f: &mut Fixture) -> Value {
    f.ok("workspace_diagnostics", json!({}))
}

fn requested(scan: &Value) -> Vec<Value> {
    scan["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| {
            json!({
                "path": file["path"],
                "expected_revision": file["revision"],
            })
        })
        .collect()
}

fn insert(f: &mut Fixture, path: &str, at: usize, text: &str) {
    let workspace = f.server.workspace_mut();
    let path = workspace.resolve(path).unwrap();
    let id = workspace.find_open(&path).unwrap();
    workspace
        .document_mut(id)
        .unwrap()
        .commit(
            None,
            &Transaction::new(vec![TextEdit::insert(BufferOffset::new(at), text)]),
            None,
            Timestamp::from_millis(1),
        )
        .unwrap();
}

#[test]
fn scan_uses_unsaved_and_disk_sources_and_auto_fix_preserves_encoding() {
    let mut f = fixture(
        WriteMode::AutoApply,
        &[
            ("open.md", "中文😀\r\n".as_bytes()),
            ("disk.md", FENCE.as_bytes()),
            ("clean.md", b"# clean\n"),
            ("broken.md", &[0xff, 0xfe, 0x00]),
        ],
    );
    let original = "中文😀\r\n\r\n```rust\r\nlet x = 1;\r\n";
    f.text("open.md");
    insert(
        &mut f,
        "open.md",
        "中文😀\r\n".len(),
        "\r\n```rust\r\nlet x = 1;\r\n",
    );

    let report = scan(&mut f);
    assert_eq!(report["scanned_files"], 3, "{report}");
    assert_eq!(report["problem_count"], 2, "{report}");
    assert_eq!(report["skipped"], json!(["broken.md"]));
    assert_eq!(report["stale"].as_array().unwrap().len(), 0);
    assert_eq!(report["complete"], false);
    let files = report["files"].as_array().unwrap();
    assert_eq!(files.len(), 2, "{files:?}");
    assert!(files.iter().all(|file| file["has_safe_fixes"] == true));
    assert!(
        files
            .iter()
            .all(|file| file["revision"].as_u64().unwrap() > 0)
    );
    assert!(files.iter().all(|file| {
        file["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|diagnostic| diagnostic["code"] == "VMD001")
    }));

    let applied = f.ok(
        "workspace_apply_safe_fixes",
        json!({ "files": requested(&report) }),
    );
    let outcomes = applied["files"].as_array().unwrap();
    assert_eq!(outcomes.len(), 2, "{applied}");
    assert!(outcomes.iter().all(|file| file["status"] == "applied"));
    assert!(outcomes.iter().all(|file| file["saved"] == true));
    assert_eq!(f.text("open.md"), format!("{original}```\r\n"));
    assert_eq!(f.read("disk.md"), format!("{FENCE}```\r\n").as_bytes());
    let workspace = f.server.workspace_mut();
    let path = workspace.resolve("open.md").unwrap();
    let id = workspace.find_open(&path).unwrap();
    let document = workspace.document_mut(id).unwrap();
    assert!(document.undo(None).unwrap().is_some());
    assert_eq!(document.text().to_string(), original);

    let after = scan(&mut f);
    assert_eq!(after["problem_count"], 1, "undo restores one open problem");
    assert_eq!(after["files"].as_array().unwrap().len(), 1);
}

#[test]
fn review_required_creates_one_proposal_per_file_and_isolates_stale_files() {
    let mut f = fixture(
        WriteMode::ReviewRequired,
        &[("a.md", FENCE.as_bytes()), ("b.md", FENCE.as_bytes())],
    );
    let report = scan(&mut f);
    std::fs::write(f.root.join("b.md"), "external\r\n").unwrap();
    let applied = f.ok(
        "workspace_apply_safe_fixes",
        json!({ "files": requested(&report) }),
    );
    let files = applied["files"].as_array().unwrap();
    assert_eq!(files[0]["path"], "a.md");
    assert_eq!(files[0]["status"], "pending_review");
    assert_eq!(files[1]["path"], "b.md");
    assert_eq!(files[1]["status"], "failed");
    assert_eq!(files[1]["code"], "REVISION_CONFLICT");
    assert_eq!(f.read("a.md"), FENCE.as_bytes());
    assert_eq!(f.read("b.md"), b"external\r\n");
    assert_eq!(f.server.proposals().count(), 1);

    let id = f.server.proposals().next().unwrap().id;
    f.accept(id).unwrap();
    assert_eq!(f.read("a.md"), format!("{FENCE}```\r\n").as_bytes());
    assert_eq!(f.read("b.md"), b"external\r\n");
}

#[test]
fn auto_apply_reports_partial_failure_and_read_only_refuses_the_whole_call() {
    let mut f = fixture(
        WriteMode::AutoApply,
        &[("a.md", FENCE.as_bytes()), ("b.md", FENCE.as_bytes())],
    );
    let report = scan(&mut f);
    std::fs::write(f.root.join("a.md"), "external\r\n").unwrap();
    let applied = f.ok(
        "workspace_apply_safe_fixes",
        json!({ "files": requested(&report) }),
    );
    let files = applied["files"].as_array().unwrap();
    assert_eq!(files[0]["status"], "failed");
    assert_eq!(files[0]["code"], "REVISION_CONFLICT");
    assert_eq!(files[1]["status"], "applied");
    assert_eq!(f.read("a.md"), b"external\r\n");
    assert_eq!(f.read("b.md"), format!("{FENCE}```\r\n").as_bytes());

    let mut read_only = fixture(WriteMode::ReadOnly, &[("a.md", FENCE.as_bytes())]);
    let failure = read_only.fail(
        "workspace_apply_safe_fixes",
        json!({ "files": [{ "path": "a.md", "expected_revision": 1 }] }),
    );
    assert_eq!(failure.code(), "WRITE_FORBIDDEN");
    assert_eq!(read_only.read("a.md"), FENCE.as_bytes());
}

#[test]
fn workspace_scan_and_batch_fix_never_reach_unlisted_documents() {
    let mut f = fixture(
        WriteMode::AutoApply,
        &[
            (".gitignore", b"ignored.md\n"),
            ("a.md", FENCE.as_bytes()),
            ("ignored.md", FENCE.as_bytes()),
            (".hidden/private.md", FENCE.as_bytes()),
        ],
    );
    let report = scan(&mut f);
    assert_eq!(report["scanned_files"], 1);
    assert_eq!(report["files"][0]["path"], "a.md");
    for path in ["ignored.md", ".hidden/private.md", "../outside.md"] {
        let outcome = f.ok(
            "workspace_apply_safe_fixes",
            json!({ "files": [{ "path": path, "expected_revision": 1 }] }),
        );
        assert_eq!(outcome["files"][0]["status"], "failed");
        assert!(
            ["NOT_FOUND", "OUTSIDE_WORKSPACE"]
                .contains(&outcome["files"][0]["code"].as_str().unwrap()),
            "{outcome}"
        );
    }
    assert_eq!(f.read("ignored.md"), FENCE.as_bytes());
    assert_eq!(f.read(".hidden/private.md"), FENCE.as_bytes());
}

#[test]
fn live_background_scan_marks_a_foreground_change_stale() {
    let mut f = fixture(
        WriteMode::AutoApply,
        &[("a.md", FENCE.as_bytes()), ("clean.md", b"# clean\n")],
    );
    f.text("a.md");
    f.text("clean.md");
    f.server.enable_live();
    let initialize = json!({
        "jsonrpc": "2.0",
        "id": 98,
        "method": "initialize",
        "params": { "protocolVersion": "2025-06-18", "clientInfo": { "name": "live-test" } },
    })
    .to_string();
    let initialized = f.server.handle_live_message(7, &initialize).unwrap();
    assert!(initialized.contains("protocolVersion"), "{initialized}");
    let request = json!({
        "jsonrpc": "2.0",
        "id": 99,
        "method": "tools/call",
        "params": { "name": "workspace_diagnostics", "arguments": {} },
    })
    .to_string();
    let prepared = f.server.handle_live_message_deferred(7, &request);
    let LiveMessage::Diagnostics(scan) = prepared else {
        panic!("workspace diagnostics must leave the foreground for its scan");
    };
    let report = scan.run();
    insert(&mut f, "a.md", FENCE.len(), "changed while scanning\r\n");
    insert(&mut f, "clean.md", "# clean\n".len(), "\n```\nnow broken\n");
    let response = f.server.complete_live_diagnostics(report);
    let response: Value = serde_json::from_str(&response).unwrap();
    let content = &response["result"]["structuredContent"];
    assert_eq!(response["result"]["isError"], false, "{response}");
    assert!(content["files"].as_array().unwrap().is_empty(), "{content}");
    assert_eq!(content["stale"][0]["path"], "a.md");
    assert_eq!(content["stale"][0]["code"], "REVISION_CONFLICT");
    assert!(content["stale"][0]["current_revision"].is_u64());
    assert_eq!(content["stale"][1]["path"], "clean.md");
    assert!(content["stale"][1]["current_revision"].is_u64());
    assert_eq!(content["complete"], false);
}

#[test]
fn live_batch_fix_keeps_committed_files_when_stopped_between_files() {
    use pica_mcp::{LiveAgent, LiveMessage};
    use pica_workspace::ScanCancel;

    let mut f = fixture(
        WriteMode::AutoApply,
        &[("a.md", FENCE.as_bytes()), ("b.md", FENCE.as_bytes())],
    );
    let files = requested(&scan(&mut f));
    f.server.enable_live();
    f.server
        .handle_live_message(
            8,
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
        "params": { "name": "workspace_apply_safe_fixes", "arguments": { "files": files } },
    });
    let LiveMessage::Fixes(mut batch) = f
        .server
        .handle_live_message_deferred(8, &request.to_string())
    else {
        panic!("Live batch fixes must diagnose on a worker");
    };
    let cancel = ScanCancel::new();
    let file = f
        .server
        .capture_live_fix(batch.next_file().unwrap())
        .unwrap();
    let prepared = file.run(&cancel).unwrap();
    let result = f
        .server
        .complete_live_fix(8, &LiveAgent::Anonymous, prepared);
    batch.report(result);
    cancel.cancel();
    let uncommitted = f
        .server
        .capture_live_fix(batch.next_file().unwrap())
        .unwrap();
    assert!(uncommitted.run(&cancel).is_none());
    let response: Value = serde_json::from_str(&batch.complete(true)).unwrap();
    let result = &response["result"]["structuredContent"];
    assert_eq!(result["files"].as_array().unwrap().len(), 1);
    assert_eq!(result["files"][0]["status"], "applied");
    assert_eq!(result["cancelled"], true);
    assert_eq!(f.read("a.md"), format!("{FENCE}```\r\n").as_bytes());
    assert_eq!(f.read("b.md"), FENCE.as_bytes());
}
