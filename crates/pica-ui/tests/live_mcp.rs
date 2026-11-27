//! Live-Attached MCP uses the GUI's exact session and broadcasts its commits.

#![allow(
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests fail loudly with the JSON-RPC response"
)]

use gpui::{AppContext, Entity, TestAppContext, VisualTestContext};
use pica_buffer::{BufferOffset, TextEdit, Timestamp, Transaction};
use pica_mcp::{McpServer, PreviewStatus, ServerConfig, WriteMode};
use pica_ui::{ReviewError, ReviewPanel, WorkbenchView, WorkspaceModel};
use pica_workspace::{DocumentId, WorkspaceConfig, WorkspaceSession};
use serde_json::{Value, json};

struct Fixture {
    _dir: tempfile::TempDir,
    model: gpui::Entity<WorkspaceModel>,
    doc: DocumentId,
}

fn fixture(cx: &mut TestAppContext, mode: WriteMode) -> Fixture {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("doc.md"), "hello 中文🙂\r\n").expect("write");
    let mut workspace =
        WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).expect("open");
    let doc = workspace
        .open_document(&workspace.resolve("doc.md").expect("resolve"))
        .expect("open document");
    let server = McpServer::new(
        workspace,
        ServerConfig {
            mode,
            ..ServerConfig::default()
        },
    );
    let model = cx.new(|_| WorkspaceModel::with_server(server));
    let fixture = Fixture {
        _dir: dir,
        model,
        doc,
    };
    let response = rpc(
        &fixture,
        cx,
        "initialize",
        json!({"protocolVersion":"2025-06-18","clientInfo":{"name":"live-test"}}),
    );
    assert!(response.get("result").is_some(), "{response}");
    fixture
}

fn rpc(fx: &Fixture, cx: &mut TestAppContext, method: &str, params: Value) -> Value {
    let id = 1;
    let request = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}).to_string();
    let response = fx
        .model
        .update(cx, |model, cx| model.handle_live_message(&request, cx))
        .expect("response");
    let value: Value = serde_json::from_str(&response).expect("JSON");
    assert_eq!(value["id"], id);
    value
}

fn tool(fx: &Fixture, cx: &mut TestAppContext, name: &str, arguments: Value) -> Value {
    let response = rpc(
        fx,
        cx,
        "tools/call",
        json!({"name":name,"arguments":arguments}),
    );
    let mut content = response["result"]["structuredContent"].clone();
    content["isError"] = response["result"]["isError"].clone();
    content
}

fn insert_user_text(fx: &Fixture, cx: &mut TestAppContext, at: usize, text: &str) {
    fx.model.update(cx, |model, cx| {
        model
            .update_document(fx.doc, cx, |document| {
                document.commit(
                    None,
                    &Transaction::new(vec![TextEdit::insert(BufferOffset::new(at), text)]),
                    None,
                    Timestamp::from_millis(1),
                )
            })
            .expect("document")
            .expect("commit");
    });
}

#[gpui::test]
fn live_reads_unsaved_rope_and_auto_apply_is_one_undoable_transaction(cx: &mut TestAppContext) {
    let fx = fixture(cx, WriteMode::AutoApply);
    insert_user_text(&fx, cx, 18, "unsaved");
    let read = tool(&fx, cx, "doc_read", json!({"path":"doc.md"}));
    assert_eq!(read["isError"], false);
    assert_eq!(read["text"], "hello 中文🙂\r\nunsaved");
    let revision = read["revision"].as_u64().expect("revision");

    let applied = tool(
        &fx,
        cx,
        "doc_apply_edits",
        json!({"path":"doc.md","expected_revision":revision,"edits":[{"range":{"start":25,"end":25},"replacement":" agent"}]}),
    );
    assert_eq!(applied["isError"], false, "{applied}");
    assert_eq!(applied["status"], "applied");
    assert_eq!(applied["saved"], true);
    fx.model.read_with(cx, |model, _| {
        assert_eq!(
            model.document(fx.doc).expect("document").text().to_string(),
            "hello 中文🙂\r\nunsaved agent"
        );
    });

    let stale = tool(
        &fx,
        cx,
        "doc_apply_edits",
        json!({"path":"doc.md","expected_revision":revision,"edits":[{"range":{"start":0,"end":0},"replacement":"bad"}]}),
    );
    assert_eq!(stale["isError"], true);
    assert_eq!(stale["code"], "REVISION_CONFLICT");

    fx.model.update(cx, |model, cx| {
        model
            .update_document(fx.doc, cx, |document| document.undo(None))
            .expect("document")
            .expect("undo");
    });
    fx.model.read_with(cx, |model, _| {
        assert_eq!(
            model.document(fx.doc).expect("document").text().to_string(),
            "hello 中文🙂\r\nunsaved"
        );
    });
}

#[gpui::test]
fn review_previews_and_human_acceptance_keep_revision_guards(cx: &mut TestAppContext) {
    let fx = fixture(cx, WriteMode::ReviewRequired);
    let read = tool(&fx, cx, "doc_read", json!({"path":"doc.md"}));
    let revision = read["revision"].as_u64().expect("revision");
    let pending = tool(
        &fx,
        cx,
        "doc_apply_edits",
        json!({"path":"doc.md","expected_revision":revision,"edits":[{"range":{"start":0,"end":5},"replacement":"你好"}]}),
    );
    assert_eq!(pending["status"], "pending_review");
    let review = cx.new(|cx| ReviewPanel::new(fx.model.clone(), cx));
    fx.model.read_with(cx, |model, _| {
        assert_eq!(
            model.document(fx.doc).expect("document").text().to_string(),
            "hello 中文🙂\r\n"
        );
    });

    let manifests = fx.model.update(cx, |model, _| model.review_manifests());
    assert_eq!(manifests.len(), 1);
    assert_eq!(manifests[0].status, PreviewStatus::Ready);
    assert_eq!(manifests[0].edit_count, 1);
    let proposal = manifests[0].id;
    let page = fx
        .model
        .update(cx, |model, _| model.review_preview_page(proposal, None));
    assert_eq!(page.expect("first page").hunks[0].before, "hello");
    review.read_with(cx, |panel, _| {
        let page = panel.review_session().page().expect("panel page");
        assert_eq!(page.hunks[0].before, "hello");
        assert_eq!(page.hunks[0].after, "你好");
        assert!(page.next_cursor.is_none());
        assert!(!panel.accept_disabled());
    });
    review
        .update(cx, |panel, cx| panel.accept(proposal, cx))
        .expect("accept after the one-page terminal review");
    assert!(review.read_with(cx, |panel, _| panel.manifests().is_empty()));
    fx.model.read_with(cx, |model, _| {
        assert_eq!(
            model.document(fx.doc).expect("document").text().to_string(),
            "你好 中文🙂\r\n"
        );
        assert_eq!(model.server().proposals().count(), 0);
    });

    let read = tool(&fx, cx, "doc_read", json!({"path":"doc.md"}));
    let revision = read["revision"].as_u64().expect("revision");
    tool(
        &fx,
        cx,
        "doc_apply_edits",
        json!({"path":"doc.md","expected_revision":revision,"edits":[{"range":{"start":0,"end":0},"replacement":"stale"}]}),
    );
    let manifests = fx.model.update(cx, |model, _| model.review_manifests());
    let proposal = manifests[0].id;
    review.update(cx, |panel, cx| panel.select(proposal, cx));
    insert_user_text(&fx, cx, 0, "user ");
    let manifests = fx.model.update(cx, |model, _| model.review_manifests());
    assert!(matches!(manifests[0].status, PreviewStatus::Stale { .. }));
    review.read_with(cx, |panel, _| {
        assert!(panel.accept_disabled());
        assert!(panel.accept_block_reason().is_some());
        let hunk = &panel.review_session().page().expect("page").hunks[0];
        assert!(hunk.before.is_empty(), "the exact edit is an insertion");
        assert_eq!(hunk.after, "stale");
        assert!(hunk.before_complete);
        assert!(hunk.after_complete);
    });
    let error = review
        .update(cx, |panel, cx| panel.accept(proposal, cx))
        .expect_err("stale proposal must fail before apply");
    assert_eq!(error, ReviewError::Stale(proposal));
    assert!(review.read_with(cx, |panel, _| panel.error().is_some()));
    assert_eq!(
        fx.model
            .read_with(cx, |model, _| model.server().proposals().count()),
        1
    );
    fx.model.read_with(cx, |model, _| {
        assert_eq!(
            model.document(fx.doc).expect("document").text().to_string(),
            "user 你好 中文🙂\r\n"
        );
    });
    review
        .update(cx, |panel, cx| panel.reject(proposal, cx))
        .expect("reject remains available while stale");
    assert_eq!(
        fx.model
            .read_with(cx, |model, _| model.server().proposals().count()),
        0
    );
}

#[gpui::test]
fn live_clients_have_independent_lifecycle_and_disconnect_cleanup(cx: &mut TestAppContext) {
    let fx = fixture(cx, WriteMode::ReadOnly);
    let call = |session: u64, method: &str, params: Value, cx: &mut TestAppContext| {
        let request = json!({"jsonrpc":"2.0","id":9,"method":method,"params":params}).to_string();
        let response = fx
            .model
            .update(cx, |model, cx| {
                model.handle_live_session(session, &request, cx)
            })
            .expect("response");
        serde_json::from_str::<Value>(&response).expect("JSON")
    };

    let denied = call(2, "tools/list", json!({}), cx);
    assert_eq!(denied["error"]["message"], "server not initialized");
    let initialized = call(
        2,
        "initialize",
        json!({"protocolVersion":"2025-06-18","clientInfo":{"name":"second-agent"}}),
        cx,
    );
    assert!(initialized.get("result").is_some(), "{initialized}");
    assert!(call(2, "tools/list", json!({}), cx).get("result").is_some());
    assert!(call(0, "tools/list", json!({}), cx).get("result").is_some());
    let duplicate = call(0, "initialize", json!({"protocolVersion":"2025-06-18"}), cx);
    assert!(duplicate.get("error").is_some());

    fx.model.update(cx, |model, _| model.end_live_session(2));
    let after_disconnect = call(2, "tools/list", json!({}), cx);
    assert_eq!(
        after_disconnect["error"]["message"],
        "server not initialized"
    );
    assert!(call(0, "tools/list", json!({}), cx).get("result").is_some());
}

fn workbench_rpc(
    view: &Entity<WorkbenchView>,
    cx: &mut VisualTestContext,
    session: u64,
    method: &str,
    params: Value,
) -> Value {
    let request = json!({"jsonrpc":"2.0","id":17,"method":method,"params":params}).to_string();
    let response = view
        .update_in(cx, |view, window, cx| {
            view.handle_live_ipc(session, &request, window, cx)
        })
        .expect("Live dispatch")
        .expect("response");
    serde_json::from_str(&response).expect("JSON")
}

#[gpui::test]
fn active_context_and_reveal_use_the_real_workbench_pane(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("first.md"), "# First\n你🙂abc\n").expect("first");
    std::fs::write(
        dir.path().join("second.md"),
        "# Other\n\n## Target 标题\nbody\n",
    )
    .expect("second");
    cx.update(pica_ui::components::init);
    let (view, cx) = cx.add_window_view(WorkbenchView::new);
    view.update_in(cx, |view, window, cx| {
        view.open_folder(dir.path(), window, cx).expect("folder");
        let path = view
            .model()
            .expect("model")
            .read(cx)
            .session()
            .resolve("first.md")
            .expect("path");
        view.open_file(
            &path,
            Some(BufferOffset::new(8)..BufferOffset::new(15)),
            window,
            cx,
        )
        .expect("open first");
    });
    cx.run_until_parked();
    let initialized = workbench_rpc(
        &view,
        cx,
        8,
        "initialize",
        json!({"protocolVersion":"2025-06-18","clientInfo":{"name":"context-test"}}),
    );
    assert!(initialized.get("result").is_some(), "{initialized}");

    let context = workbench_rpc(
        &view,
        cx,
        8,
        "tools/call",
        json!({"name":"editor_get_context","arguments":{}}),
    );
    let context = &context["result"]["structuredContent"];
    assert_eq!(context["path"], "first.md");
    assert_eq!(context["selected_text"], "你🙂");
    assert_eq!(context["selection"], json!({"start":8,"end":15}));
    assert_eq!(context["section_slug"], "first");
    assert!(context["revision"].as_u64().is_some());

    let resource = workbench_rpc(
        &view,
        cx,
        8,
        "resources/read",
        json!({"uri":"pica://editor/active"}),
    );
    let text = resource["result"]["contents"][0]["text"]
        .as_str()
        .expect("resource text");
    let active: Value = serde_json::from_str(text).expect("active JSON");
    assert_eq!(active["selected_text"], "你🙂");

    let outline = workbench_rpc(
        &view,
        cx,
        8,
        "tools/call",
        json!({"name":"doc_outline","arguments":{"path":"second.md"}}),
    );
    let slug = outline["result"]["structuredContent"]["headings"][1]["slug"]
        .as_str()
        .expect("slug")
        .to_owned();
    let revealed = workbench_rpc(
        &view,
        cx,
        8,
        "tools/call",
        json!({"name":"editor_reveal","arguments":{"path":"second.md","section_slug":slug}}),
    );
    assert_eq!(revealed["result"]["structuredContent"]["revealed"], true);
    let active = view
        .read_with(cx, |view, _| view.active_document())
        .expect("active document");
    let model = view
        .read_with(cx, |view, _| view.model().cloned())
        .expect("model");
    assert_eq!(
        model
            .read_with(cx, |model, _| model
                .session()
                .document_path(active)
                .cloned())
            .expect("path")
            .to_string(),
        "second.md"
    );
    let editor = view
        .read_with(cx, |view, _| view.active_editor().cloned())
        .expect("editor");
    let head = editor.read_with(cx, |editor, cx| editor.selections(cx).primary().head);
    assert_eq!(head, BufferOffset::new(9));
}
