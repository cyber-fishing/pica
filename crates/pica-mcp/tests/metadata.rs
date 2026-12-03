//! Frontmatter, AST and backlink tools/resources, including semantic updates.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::fixture;
use pica_mcp::{ProposalAction, WriteMode};
use serde_json::{Value, json};

fn resource(f: &mut common::Fixture, uri: &str) -> Value {
    let response = f.rpc("resources/read", json!({ "uri": uri }));
    serde_json::from_str(response["result"]["contents"][0]["text"].as_str().unwrap()).unwrap()
}

#[test]
fn frontmatter_tool_and_resource_read_closed_yaml_and_toml() {
    let yaml = "---\ntitle: 笔记 🙂\ntags: [one, two]\ncustom:\n  answer: 42\n---\n# Body\n";
    let toml = "+++\ntitle = \"TOML\"\ndraft = true\n+++\nbody\n";
    let mut f = fixture(
        WriteMode::ReadOnly,
        &[("笔记/a.md", yaml.as_bytes()), ("b.md", toml.as_bytes())],
    );
    let a = f.ok("doc_frontmatter", json!({ "path": "笔记/a.md" }));
    assert_eq!(a["revision"], 1);
    assert_eq!(a["frontmatter"]["title"], "笔记 🙂");
    assert_eq!(a["frontmatter"]["tags"], json!(["one", "two"]));
    assert_eq!(a["frontmatter"]["custom"]["answer"], "42");
    let resource = resource(&mut f, "pica://doc/%E7%AC%94%E8%AE%B0/a.md/frontmatter");
    assert_eq!(resource, a);

    let b = f.ok("doc_frontmatter", json!({ "path": "b.md" }));
    assert_eq!(b["frontmatter"], json!({ "title": "TOML", "draft": true }));
}

#[test]
fn invalid_or_missing_frontmatter_is_null_not_partial_metadata() {
    let mut f = fixture(
        WriteMode::ReadOnly,
        &[("a.md", b"---\n[broken\n---\nbody\n"), ("b.md", b"body\n")],
    );
    for path in ["a.md", "b.md"] {
        assert_eq!(
            f.ok("doc_frontmatter", json!({ "path": path }))["frontmatter"],
            Value::Null
        );
    }
}

#[test]
fn backlinks_include_incoming_outgoing_missing_and_exact_offsets() {
    let a = "# A\n\n[to B](b.md#target)\n";
    let b = "---\ntitle: B\n---\n# target\n\n[to A](a.md) [gone](missing.md) [web](https://example.com)\n";
    let mut f = fixture(
        WriteMode::ReadOnly,
        &[("a.md", a.as_bytes()), ("b.md", b.as_bytes())],
    );
    let links = f.ok("doc_backlinks", json!({ "path": "a.md" }));
    assert_eq!(links["incoming"].as_array().unwrap().len(), 1);
    assert_eq!(links["incoming"][0]["source"], "b.md");
    assert_eq!(links["incoming"][0]["target"], "a.md");
    assert_eq!(links["incoming"][0]["status"], "valid");
    assert_eq!(links["outgoing"].as_array().unwrap().len(), 1);
    let span = &links["outgoing"][0]["edit_span"];
    assert_eq!(
        &a[span["start"].as_u64().unwrap() as usize..span["end"].as_u64().unwrap() as usize],
        "b.md#target"
    );
    assert_eq!(resource(&mut f, "pica://doc/a.md/backlinks"), links);

    let b_links = f.ok("doc_backlinks", json!({ "path": "b.md" }));
    let outgoing = b_links["outgoing"].as_array().unwrap();
    assert_eq!(outgoing.len(), 2, "external links are not workspace edges");
    assert!(outgoing.iter().any(|link| link["status"] == "missing"));
}

#[test]
fn ast_tool_and_resource_share_the_safe_current_cst_conversion() {
    let markdown = "---\ntitle: AST\n---\n# 标题\n\n<script>alert(1)</script>\n\n![remote](https://127.0.0.1/x.png) ![local](image.png)\n";
    let mut f = fixture(WriteMode::ReadOnly, &[("a.md", markdown.as_bytes())]);
    let result = f.ok("doc_ast", json!({ "path": "a.md" }));
    assert_eq!(result["revision"], 1);
    assert_eq!(result["ast"]["pandoc-api-version"], json!([1, 23, 1]));
    assert_eq!(result["ast"]["meta"]["title"]["t"], "MetaString");
    let text = result["ast"].to_string();
    assert!(!text.contains("<script"), "{text}");
    assert!(!text.contains("127.0.0.1"), "{text}");
    assert!(text.contains("image.png"), "{text}");
    assert_eq!(resource(&mut f, "pica://doc/a.md/ast"), result);
}

#[test]
fn frontmatter_update_is_revision_checked_undoable_and_body_preserving() {
    let source = "---\r\ntitle: old\r\nremove: yes\r\n---\r\n# 正文 🙂\r\n保持  \r\n";
    let mut f = fixture(WriteMode::AutoApply, &[("a.md", source.as_bytes())]);
    let stale = f.fail(
        "doc_update_frontmatter",
        json!({ "path": "a.md", "expected_revision": 999,
                "patch": { "title": "新" } }),
    );
    assert_eq!(stale.code(), "REVISION_CONFLICT");
    assert_eq!(f.read("a.md"), source.as_bytes());

    let reply = f.ok(
        "doc_update_frontmatter",
        json!({ "path": "a.md", "expected_revision": 1,
                "patch": { "title": "新 标题 🙂", "nested": { "ok": true } },
                "remove_keys": ["remove"] }),
    );
    assert_eq!(reply["status"], "applied");
    assert_eq!(reply["revision"], 2);
    assert_eq!(reply["saved"], true);
    let updated = String::from_utf8(f.read("a.md")).unwrap();
    assert!(updated.starts_with("---\r\n"), "{updated:?}");
    assert!(
        updated.ends_with("---\r\n# 正文 🙂\r\n保持  \r\n"),
        "{updated:?}"
    );
    let metadata = f.ok("doc_frontmatter", json!({ "path": "a.md" }));
    assert_eq!(metadata["frontmatter"]["title"], "新 标题 🙂");
    assert_eq!(metadata["frontmatter"]["nested"]["ok"], true);
    assert!(metadata["frontmatter"].get("remove").is_none());
    assert!(f.undo("a.md").ends_with("# 正文 🙂\r\n保持  \r\n"));
}

#[test]
fn frontmatter_update_creates_a_block_and_honors_review() {
    let mut f = fixture(WriteMode::ReviewRequired, &[("a.md", b"# A\nbody\n")]);
    let reply = f.ok(
        "doc_update_frontmatter",
        json!({ "path": "a.md", "expected_revision": 1,
                "patch": { "title": "Reviewed" } }),
    );
    assert_eq!(reply["status"], "pending_review");
    assert_eq!(f.read("a.md"), b"# A\nbody\n");
    let proposal = f.server.proposals().next().unwrap().clone();
    assert!(matches!(proposal.action, ProposalAction::Edits { .. }));
    f.accept(proposal.id).unwrap();
    let text = f.text("a.md");
    assert!(text.starts_with("---\n"), "{text:?}");
    assert!(text.ends_with("---\n\n# A\nbody\n"), "{text:?}");

    f.ok(
        "doc_update_frontmatter",
        json!({ "path": "a.md", "expected_revision": 2, "patch": { "bad": null } }),
    );
    let pending = f.server.proposals().next().unwrap().id;
    // YAML can represent null, so this second valid proposal remains ordinary.
    assert!(f.server.reject_proposal(pending).is_ok());
}

#[test]
fn live_backlinks_uses_the_background_index_and_preserves_request_ids_on_cancel() {
    use pica_mcp::LiveMessage;
    use pica_workspace::{ScanCancel, ScanProgress};

    let mut f = fixture(
        WriteMode::ReadOnly,
        &[("a.md", b"# A\n"), ("b.md", b"[to A](a.md)\n")],
    );
    f.server.enable_live();
    let initialized = f
        .server
        .handle_live_message(
            1,
            &json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": { "protocolVersion": "2025-06-18" },
            })
            .to_string(),
        )
        .unwrap();
    assert!(initialized.contains("protocolVersion"));

    let call = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": { "name": "doc_backlinks", "arguments": { "path": "a.md" } },
    });
    let LiveMessage::Index(index) = f.server.handle_live_message_deferred(1, &call.to_string())
    else {
        panic!("Live backlinks must run on the workspace index worker");
    };
    let cancel = ScanCancel::new();
    let result = index.run_cancellable(&cancel, |stage| {
        if matches!(stage, ScanProgress::Files { done: 1, .. }) {
            cancel.cancel();
        }
    });
    assert!(cancel.is_cancelled());
    let stopped: Value = serde_json::from_str(&result.complete(true)).unwrap();
    assert_eq!(stopped["id"], 2);
    assert_eq!(stopped["result"]["isError"], true);
    assert!(stopped.to_string().contains("CANCELLED"));
    assert!(!stopped.to_string().contains("incoming"));

    let request = json!({
        "jsonrpc": "2.0",
        "id": "resource",
        "method": "resources/read",
        "params": { "uri": "pica://doc/a.md/backlinks" },
    });
    let LiveMessage::Index(index) = f
        .server
        .handle_live_message_deferred(1, &request.to_string())
    else {
        panic!("backlinks resource must also run on the index worker");
    };
    let response: Value = serde_json::from_str(
        &index
            .run_cancellable(&ScanCancel::new(), |_| {})
            .complete(false),
    )
    .unwrap();
    assert_eq!(response["id"], "resource");
    let links: Value =
        serde_json::from_str(response["result"]["contents"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(links["incoming"][0]["source"], "b.md");
}
