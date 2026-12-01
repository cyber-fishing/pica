//! Live read-only reviewer protocol coverage.

#![allow(clippy::unwrap_used, clippy::panic)]

mod common;

use common::fixture;
use pica_mcp::{LiveAgent, LiveMessage, McpServer, ProposalId, WriteMode};
use serde_json::{Value, json};

fn request(
    server: &mut McpServer,
    session: u64,
    agent: &LiveAgent,
    method: &str,
    params: Value,
) -> Value {
    let message = json!({"jsonrpc":"2.0", "id":1, "method":method, "params":params});
    let LiveMessage::Response(Some(response)) =
        server.handle_live_message_as(session, agent.clone(), &message.to_string())
    else {
        panic!("expected an immediate response")
    };
    serde_json::from_str(&response).unwrap()
}

fn tool(
    server: &mut McpServer,
    session: u64,
    agent: &LiveAgent,
    name: &str,
    arguments: Value,
) -> Value {
    request(
        server,
        session,
        agent,
        "tools/call",
        json!({"name":name, "arguments":arguments}),
    )["result"]["structuredContent"]
        .clone()
}

fn connect(server: &mut McpServer, session: u64, agent: &LiveAgent) -> Value {
    request(
        server,
        session,
        agent,
        "initialize",
        json!({
            "protocolVersion":"2025-06-18", "clientInfo":{"name":"same name"},
        }),
    )["result"]["capabilities"]
        .clone()
}

#[test]
fn only_authorized_live_reviewers_can_list_and_page_exact_diffs() {
    let mut f = fixture(WriteMode::ReviewRequired, &[]);
    let headless = f.rpc("tools/list", json!({}));
    assert!(!headless.to_string().contains("proposal_read"));

    let server = &mut f.server;
    server.enable_live();
    let author = LiveAgent::Author("a".into());
    let reviewer = LiveAgent::Reviewer("b".into());
    let same_principal = LiveAgent::Reviewer("a".into());
    assert_eq!(
        connect(server, 1, &author)["experimental"]["picaReview"]["role"],
        "author"
    );
    assert_eq!(
        connect(server, 2, &reviewer)["experimental"]["picaReview"]["feedback"],
        "poll"
    );
    connect(server, 3, &same_principal);

    let list = request(server, 1, &author, "tools/list", json!({}));
    assert!(!list.to_string().contains("proposal_read"));
    let list = request(server, 2, &reviewer, "tools/list", json!({}));
    assert!(list.to_string().contains("proposal_read"));
    assert!(!list.to_string().contains("proposal_accept"));

    let large = "原文👩‍🚀\r\n".repeat(1200);
    let path = "目录 🙂/新笔记.md";
    std::fs::create_dir_all(f.root.join("目录 🙂")).unwrap();
    let created = tool(
        server,
        1,
        &author,
        "doc_create",
        json!({"path":path, "content":large}),
    );
    let id = created["proposal_id"].as_u64().unwrap();
    let args = json!({"proposal_id":id});
    assert_eq!(
        tool(server, 1, &author, "proposal_read", args.clone())["code"],
        "REVIEWER_REQUIRED"
    );
    assert_eq!(
        tool(server, 3, &same_principal, "proposal_get", args.clone())["code"],
        "NOT_FOUND"
    );
    assert_eq!(
        tool(server, 3, &same_principal, "proposal_read", args.clone())["code"],
        "NOT_FOUND"
    );

    let mut page = tool(server, 2, &reviewer, "proposal_read", args.clone());
    assert_eq!(page["action"]["path"], path);
    assert_eq!(page["base_revisions"], json!({}));
    let hash = page["plan_hash"].clone();
    let mut contents = String::new();
    let mut pages = 0;
    loop {
        pages += 1;
        assert_eq!(page["plan_hash"], hash);
        for hunk in page["hunks"].as_array().unwrap() {
            assert_eq!(hunk["after_offset"], contents.len());
            assert_eq!(hunk["before"], "");
            contents.push_str(hunk["after"].as_str().unwrap());
        }
        let Some(cursor) = page["next_cursor"].as_str() else {
            break;
        };
        page = tool(
            server,
            2,
            &reviewer,
            "proposal_read",
            json!({"proposal_id":id, "cursor":cursor}),
        );
    }
    assert!(pages > 1);
    assert_eq!(contents, large);
    server.reject_proposal(ProposalId::new(id)).unwrap();
    let author_result = tool(server, 1, &author, "proposal_get", args.clone());
    assert_eq!(
        tool(server, 2, &reviewer, "proposal_get", args),
        author_result
    );
    assert_eq!(author_result["state"], "rejected");
    assert_eq!(
        tool(
            server,
            2,
            &reviewer,
            "proposal_list",
            json!({
                "path":path, "status":"rejected", "author_principal":"a"
            })
        )["proposals"][0],
        author_result
    );
}

#[test]
fn list_cursor_preserves_order_and_is_bound_to_the_filters() {
    let mut f = fixture(WriteMode::ReviewRequired, &[]);
    let server = &mut f.server;
    server.enable_live();
    let author = LiveAgent::Author("a".into());
    let reviewer = LiveAgent::Reviewer("b".into());
    connect(server, 1, &author);
    connect(server, 2, &reviewer);
    for index in 0..51 {
        let result = tool(
            server,
            1,
            &author,
            "doc_create",
            json!({
                "path":format!("{index}.md"), "content": "a"
            }),
        );
        assert_eq!(result["proposal_id"], index);
    }
    let first = tool(
        server,
        2,
        &reviewer,
        "proposal_list",
        json!({"status":"pending"}),
    );
    assert_eq!(first["proposals"].as_array().unwrap().len(), 50);
    let cursor = first["next_cursor"].as_str().unwrap();
    let second = tool(
        server,
        2,
        &reviewer,
        "proposal_list",
        json!({"status":"pending", "cursor":cursor}),
    );
    assert_eq!(second["proposals"].as_array().unwrap().len(), 1);
    assert_eq!(second["proposals"][0]["proposal_id"], 50);
    assert!(second["next_cursor"].is_null());
    assert_eq!(
        tool(
            server,
            2,
            &reviewer,
            "proposal_list",
            json!({"status":"accepted", "cursor":cursor})
        )["code"],
        "INVALID_ARGUMENT"
    );
}

#[test]
fn a_rename_page_pins_every_open_referencing_documents_revision() {
    let mut f = fixture(
        WriteMode::ReviewRequired,
        &[
            ("a.md", b"# A\n"),
            ("one.md", b"[A](a.md)\n"),
            ("two.md", b"[A](a.md)\n"),
        ],
    );
    let one = f.revision("one.md");
    let two = f.revision("two.md");
    let server = &mut f.server;
    server.enable_live();
    let author = LiveAgent::Author("a".into());
    let reviewer = LiveAgent::Reviewer("b".into());
    connect(server, 1, &author);
    connect(server, 2, &reviewer);

    let id = tool(
        server,
        1,
        &author,
        "doc_rename",
        json!({"from_path":"a.md", "to_path":"new.md"}),
    )["proposal_id"]
        .as_u64()
        .unwrap();
    let page = tool(
        server,
        2,
        &reviewer,
        "proposal_read",
        json!({"proposal_id":id}),
    );
    assert_eq!(page["base_revisions"], json!({"one.md":one, "two.md":two}));
    assert_eq!(
        page["manifest"]["paths"],
        json!(["a.md", "new.md", "one.md", "two.md"])
    );
    assert_eq!(page["hunks"].as_array().unwrap().len(), 2);
    assert_eq!(std::fs::read(f.root.join("a.md")).unwrap(), b"# A\n");
    assert!(!f.root.join("new.md").exists());
}
