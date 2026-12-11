//! Protocol layer: minimal JSON-RPC handshake, negotiation, lifecycle, framing,
//! and direct control-plane command validation.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

mod common;

use std::io::Cursor;

use common::fixture;
use pica_mcp::{McpServer, ServerConfig, WriteMode};
use pica_workspace::{WorkspaceConfig, WorkspaceSession};
use serde_json::{Value, json};

fn bare_server() -> (tempfile::TempDir, McpServer) {
    let dir = tempfile::tempdir().unwrap();
    let workspace = WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).unwrap();
    (dir, McpServer::new(workspace, ServerConfig::default()))
}

fn send(server: &mut McpServer, message: &Value) -> Option<Value> {
    server
        .handle_message(&message.to_string())
        .map(|line| serde_json::from_str(&line).unwrap())
}

#[test]
fn initialize_negotiates_the_protocol_version() {
    for (asked, expected) in [
        ("2024-11-05", "2024-11-05"),
        ("2025-03-26", "2025-03-26"),
        ("2025-06-18", "2025-06-18"),
        ("2099-01-01", "2025-06-18"),
    ] {
        let (_dir, mut server) = bare_server();
        let response = send(
            &mut server,
            &json!({ "jsonrpc": "2.0", "id": "init", "method": "initialize",
                     "params": { "protocolVersion": asked, "clientInfo": { "name": "x" } } }),
        )
        .unwrap();
        assert_eq!(response["id"], "init");
        let result = &response["result"];
        assert_eq!(result["protocolVersion"], expected);
        assert_eq!(result["capabilities"], json!({ "tools": {} }));
        assert_eq!(result["serverInfo"]["name"], "pica");
        assert_eq!(result["serverInfo"]["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(server.client(), "x");
    }
}

#[test]
fn initialize_without_a_version_is_invalid_params() {
    let (_dir, mut server) = bare_server();
    let response = send(
        &mut server,
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }),
    )
    .unwrap();
    assert_eq!(response["error"]["code"], -32602);
}

#[test]
fn requests_before_initialize_are_rejected_except_ping() {
    let (_dir, mut server) = bare_server();
    for method in ["tools/list", "tools/call", "nope"] {
        let response = send(
            &mut server,
            &json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": {} }),
        )
        .unwrap();
        assert_eq!(response["error"]["code"], -32002, "{method}");
        assert_eq!(response["error"]["message"], "server not initialized");
    }
    let ping = send(
        &mut server,
        &json!({ "jsonrpc": "2.0", "id": 2, "method": "ping" }),
    )
    .unwrap();
    assert_eq!(ping["result"], json!({}));
}

#[test]
fn notifications_and_client_responses_produce_no_output() {
    let (_dir, mut server) = bare_server();
    for message in [
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
        json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": { "requestId": 1 } }),
        json!({ "jsonrpc": "2.0", "method": "ping" }),
        json!({ "jsonrpc": "2.0", "id": 9, "result": {} }),
    ] {
        assert!(
            server.handle_message(&message.to_string()).is_none(),
            "{message}"
        );
    }
}

#[test]
fn ping_unknown_methods_and_numeric_or_string_ids() {
    let mut fixture = fixture(WriteMode::ReadOnly, &[]);
    assert_eq!(fixture.rpc("ping", json!({}))["result"], json!({}));
    let unknown = fixture.rpc("does/not/exist", json!({}));
    assert_eq!(unknown["error"]["code"], -32601);

    let response = send(
        &mut fixture.server,
        &json!({ "jsonrpc": "2.0", "id": "abc", "method": "ping" }),
    )
    .unwrap();
    assert_eq!(response["id"], "abc");
}

#[test]
fn malformed_messages_get_standard_errors() {
    let (_dir, mut server) = bare_server();
    let cases: [(&str, i64); 6] = [
        ("{not json", -32700),
        ("", -32700),
        ("[1,2]", -32600),
        ("\"text\"", -32600),
        (r#"{"jsonrpc":"1.0","id":1,"method":"ping"}"#, -32600),
        (r#"{"jsonrpc":"2.0","id":1}"#, -32600),
    ];
    for (line, code) in cases {
        let response: Value = serde_json::from_str(&server.handle_message(line).unwrap()).unwrap();
        assert_eq!(response["error"]["code"], code, "{line}");
        assert!(response["id"].is_null() || response["id"] == 1, "{line}");
    }
    let bad_id: Value = serde_json::from_str(
        &server
            .handle_message(r#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(bad_id["error"]["code"], -32600);
    assert!(bad_id["id"].is_null());
}

#[test]
fn serve_survives_garbage_and_still_answers() {
    let (_dir, mut server) = bare_server();
    let mut input: Vec<u8> = Vec::new();
    input.extend_from_slice(b"garbage\n\n   \n{\"jsonrpc\":\n[]\n");
    input.extend_from_slice(&[0xff, 0xfe, b'\n']);
    input.extend_from_slice(b"{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"ping\"}\n");
    input.extend_from_slice(b"{\"jsonrpc\":\"2.0\",\"id\":8,\"method\":\"ping\"}"); // no final newline
    let mut output = Vec::new();
    server.serve(Cursor::new(input), &mut output).unwrap();

    let text = String::from_utf8(output).unwrap();
    let lines: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(lines.len(), 6, "{text}");
    for garbage in &lines[..4] {
        assert!(garbage["error"]["code"] == -32700 || garbage["error"]["code"] == -32600);
    }
    assert_eq!(lines[4]["id"], 7);
    assert_eq!(lines[4]["result"], json!({}));
    assert_eq!(lines[5]["id"], 8);
}

#[test]
fn unknown_commands_and_unknown_arguments_are_invalid_arguments() {
    let mut fixture = fixture(WriteMode::AutoApply, &[("a.md", b"x")]);
    assert_eq!(fixture.fail("nope", json!({})).code(), "INVALID_ARGUMENT");
    assert_eq!(
        fixture
            .fail("doc_read", json!({ "path": "a.md", "surprise": 1 }))
            .code(),
        "INVALID_ARGUMENT"
    );
    assert_eq!(
        fixture.fail("doc_read", json!({})).code(),
        "INVALID_ARGUMENT"
    );
}

#[test]
fn no_method_or_command_can_accept_a_proposal() {
    let mut fixture = fixture(WriteMode::ReviewRequired, &[]);
    for name in fixture.server.available_commands() {
        // `proposal_get` is the author's read-only record; it decides nothing.
        if name == "proposal_get" {
            continue;
        }
        for word in ["proposal", "accept", "reject", "review", "approve"] {
            assert!(!name.contains(word), "{name}");
        }
    }
    for method in [
        "proposals/list",
        "proposals/accept",
        "proposals/reject",
        "proposals/preview",
        "proposals/page",
        "pica/acceptProposal",
        "pica/previewProposal",
        "tools/accept",
        "tools/preview",
        "resources/list",
        "resources/read",
    ] {
        assert_eq!(
            fixture.rpc(method, json!({ "id": 0 }))["error"]["code"],
            -32601,
            "{method}"
        );
    }
    assert_eq!(
        fixture.fail("accept_proposal", json!({ "id": 0 })).code(),
        "INVALID_ARGUMENT"
    );
}
