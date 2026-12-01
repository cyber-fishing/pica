//! `proposal_get`: the author's read-only record of its own proposals (#79).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

mod common;

use common::fixture;
use pica_mcp::{McpServer, WriteMode};
use serde_json::{Value, json};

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

    f.accept(pico_id(id)).unwrap();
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
    f.server.reject_proposal(pico_id(id)).unwrap();
    let rejected = f.ok("proposal_get", json!({ "proposal_id": id }));
    assert_eq!(rejected["state"], "rejected");
    assert_eq!(rejected["resolved_by"], json!({"kind":"human"}));
    assert!(f.server.reject_proposal(pico_id(id)).is_err());
    assert_eq!(f.ok("proposal_get", json!({ "proposal_id": id })), rejected);
    assert!(rejected["base_revision"].is_null());
    assert_eq!(
        f.fail("proposal_get", json!({ "proposal_id": 999 })).code(),
        "NOT_FOUND"
    );
}

#[test]
fn same_name_live_clients_see_only_their_own_proposals_and_freshness() {
    let mut f = fixture(
        WriteMode::ReviewRequired,
        &[("笔记.md", "原文🙂\r\n".as_bytes())],
    );
    let revision = f.revision("笔记.md");
    let server = &mut f.server;
    for session in [1, 2] {
        let result = live_call(
            server,
            session,
            "initialize",
            json!({
                "protocolVersion": "2025-06-18", "clientInfo": { "name": "same-name" }
            }),
        );
        assert!(result.get("result").is_some(), "{result}");
    }
    let submit = |server: &mut McpServer, session, replacement| {
        live_tool(
            server,
            session,
            "doc_apply_edits",
            json!({
                "path": "笔记.md", "expected_revision": revision,
                "edits": [{ "range": { "start": 0, "end": 3 }, "replacement": replacement }]
            }),
        )["proposal_id"]
            .as_u64()
            .unwrap()
    };
    let first = submit(server, 1, "甲");
    let second = submit(server, 2, "乙");
    let status = |server: &mut McpServer, session, id| {
        live_tool(
            server,
            session,
            "proposal_get",
            json!({ "proposal_id": id }),
        )
    };
    assert_eq!(status(server, 2, first)["code"], "NOT_FOUND");
    assert_eq!(status(server, 2, second)["freshness"], "ready");

    f.accept(pico_id(first)).unwrap();
    assert_eq!(status(&mut f.server, 1, first)["outcome"]["saved"], true);
    assert_eq!(status(&mut f.server, 2, second)["freshness"], "stale");
    assert!(f.accept(pico_id(second)).is_err());
    let stale = status(&mut f.server, 2, second);
    assert_eq!(stale["state"], "pending");
    assert_eq!(stale["last_error"]["code"], "REVISION_CONFLICT");
    f.server.reject_proposal(pico_id(second)).unwrap();
    assert_eq!(status(&mut f.server, 2, second)["state"], "rejected");
    assert!(f.server.end_live_session(2));
    let reconnected = live_call(
        &mut f.server,
        3,
        "initialize",
        json!({
            "protocolVersion": "2025-06-18", "clientInfo": { "name": "same-name" }
        }),
    );
    assert!(reconnected.get("result").is_some(), "{reconnected}");
    assert_eq!(status(&mut f.server, 3, second)["code"], "NOT_FOUND");
    assert_eq!(
        f.ok("doc_read", json!({"path":"笔记.md"}))["text"],
        "甲文🙂\r\n"
    );
}

fn live_call(server: &mut McpServer, session: u64, method: &str, params: Value) -> Value {
    let request = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
    let response = server
        .handle_live_message(session, &request.to_string())
        .unwrap();
    serde_json::from_str(&response).unwrap()
}

fn live_tool(server: &mut McpServer, session: u64, name: &str, arguments: Value) -> Value {
    let response = live_call(
        server,
        session,
        "tools/call",
        json!({ "name": name, "arguments": arguments }),
    );
    response["result"]["structuredContent"].clone()
}

fn pico_id(raw: u64) -> pica_mcp::ProposalId {
    pica_mcp::ProposalId::new(raw)
}

#[test]
fn authenticated_author_can_read_its_history_after_reconnect_and_revocation_blocks_calls() {
    use pica_mcp::LiveAgent;

    let mut f = fixture(WriteMode::ReviewRequired, &[]);
    f.server.enable_live();
    let mut request = |session, agent, method, params| {
        let request = json!({"jsonrpc":"2.0", "id":1, "method":method, "params":params});
        let pica_mcp::LiveMessage::Response(Some(response)) =
            f.server
                .handle_live_message_as(session, agent, &request.to_string())
        else {
            panic!("expected an immediate response")
        };
        serde_json::from_str::<Value>(&response).unwrap()["result"].clone()
    };
    let init = json!({"protocolVersion":"2025-06-18","clientInfo":{"name":"same-name"}});
    let author = LiveAgent::Author("author".to_owned());
    let reviewer = LiveAgent::Reviewer("reviewer".to_owned());
    for (session, identity) in [
        (1, author.clone()),
        (2, author.clone()),
        (3, reviewer.clone()),
    ] {
        assert!(request(session, identity, "initialize", init.clone()).is_object());
    }
    let create = json!({"name":"doc_create","arguments":{"path":"example.md","content":"draft"}});
    let pending = request(1, author.clone(), "tools/call", create.clone());
    let id = pending["structuredContent"]["proposal_id"]
        .as_u64()
        .unwrap();
    let query = json!({"name":"proposal_get","arguments":{"proposal_id":id}});
    assert_eq!(
        request(2, author, "tools/call", query)["structuredContent"]["author_principal"],
        "author"
    );
    let listing = request(3, reviewer.clone(), "tools/list", json!({}));
    let names = listing["tools"].as_array().unwrap();
    assert!(names.iter().any(|tool| tool["name"] == "doc_read"));
    for name in ["doc_create", "doc_export", "editor_reveal"] {
        assert!(!names.iter().any(|tool| tool["name"] == name));
    }
    assert_eq!(
        request(3, reviewer, "tools/call", create.clone())["structuredContent"]["code"],
        "WRITE_FORBIDDEN"
    );
    assert_eq!(
        request(2, LiveAgent::Revoked, "tools/call", create)["structuredContent"]["code"],
        "REVIEWER_REQUIRED"
    );
}
