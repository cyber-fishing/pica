//! Live-Attached MCP uses the GUI's exact session and broadcasts its commits.

#![allow(
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests fail loudly with the JSON-RPC response"
)]

use gpui::{AppContext, Entity, TestAppContext, VisualTestContext};
use gpui_kit::test::TestWindowExt;
use pica_buffer::{BufferOffset, TextEdit, Timestamp, Transaction};
use pica_editor::ProjectionPolicy;
use pica_mcp::{McpServer, PreviewStatus, ServerConfig, WriteMode};
use pica_ui::{DirtyFlags, ReviewError, ReviewPanel, WorkbenchView, WorkspaceModel};
use pica_workspace::{DocumentId, WorkspaceConfig, WorkspaceSession};
use serde_json::{Value, json};

struct Fixture {
    _dir: tempfile::TempDir,
    model: gpui::Entity<WorkspaceModel>,
    doc: DocumentId,
}

fn enable_plugins(cx: &mut gpui::App) {
    pica_ui::SettingsManager::ensure(cx).update(cx, |manager, cx| {
        let mut settings = manager.settings().clone();
        settings.plugins.set_enabled("agent_review", true);
        settings.plugins.set_enabled("live_mcp", true);
        manager
            .save(settings, cx)
            .expect("enable Agent and MCP plugins");
    });
}

fn fixture(cx: &mut TestAppContext, mode: WriteMode) -> Fixture {
    cx.update(enable_plugins);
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
        let activity = model
            .latest_agent_activity()
            .expect("Agent activity status");
        assert_eq!(activity.client(), Some("live-test"));
        assert_eq!(activity.path.as_str(), "doc.md");
        assert_eq!(
            activity.edits[0].after,
            BufferOffset::new(25)..BufferOffset::new(31)
        );
        assert!(activity.saved);
    });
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
    assert_eq!(
        fx.model
            .read_with(cx, |model, _| model.server().live_client_count()),
        1
    );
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
    assert_eq!(
        fx.model
            .read_with(cx, |model, _| model.server().live_client_count()),
        2
    );
    assert!(call(2, "tools/list", json!({}), cx).get("result").is_some());
    fx.model.update(cx, |model, cx| {
        model.report_live_error("socket dispatch failed", cx)
    });
    assert_eq!(
        fx.model
            .read_with(cx, |model, _| model.last_live_error().map(str::to_owned)),
        Some("socket dispatch failed".to_owned())
    );
    assert!(call(0, "tools/list", json!({}), cx).get("result").is_some());
    assert_eq!(
        fx.model
            .read_with(cx, |model, _| model.last_live_error().map(str::to_owned)),
        None
    );
    let duplicate = call(0, "initialize", json!({"protocolVersion":"2025-06-18"}), cx);
    assert!(duplicate.get("error").is_some());

    fx.model
        .update(cx, |model, cx| model.end_live_session(2, cx));
    assert_eq!(
        fx.model
            .read_with(cx, |model, _| model.server().live_client_count()),
        1
    );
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

fn workbench_tool(
    view: &Entity<WorkbenchView>,
    cx: &mut VisualTestContext,
    session: u64,
    name: &str,
    arguments: Value,
) -> Value {
    let response = workbench_rpc(
        view,
        cx,
        session,
        "tools/call",
        json!({"name":name,"arguments":arguments}),
    );
    let content = response["result"]["structuredContent"].clone();
    assert_eq!(response["result"]["isError"], false, "{content}");
    content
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
    cx.update(|cx| {
        pica_ui::components::init(cx);
        enable_plugins(cx);
    });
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

#[gpui::test]
fn agent_ranges_cover_documents_and_panes_remap_expire_and_release(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("first.md"), "你🙂abc\n").expect("first");
    std::fs::write(dir.path().join("second.md"), "other\n").expect("second");
    cx.update(|cx| {
        pica_ui::components::init(cx);
        enable_plugins(cx);
    });
    let slot: std::rc::Rc<std::cell::RefCell<Option<Entity<WorkbenchView>>>> = Default::default();
    let out = std::rc::Rc::clone(&slot);
    let (_, cx) = cx.add_window_view(move |window, cx| {
        let view = cx.new(|cx| WorkbenchView::new(window, cx));
        *out.borrow_mut() = Some(view.clone());
        pica_ui::components::window_root(view, window, cx)
    });
    let view = slot.borrow_mut().take().expect("workbench");
    let (first, second, model) = view.update_in(cx, |view, window, cx| {
        view.open_folder(dir.path(), window, cx).expect("folder");
        let model = view.model().expect("model").clone();
        model.update(cx, |model, _| model.set_mcp_mode(WriteMode::AutoApply));
        let first_path = model
            .read(cx)
            .session()
            .resolve("first.md")
            .expect("first path");
        let first = view
            .open_file(&first_path, None, window, cx)
            .expect("first");
        view.split_right(window, cx);
        view.split_right(window, cx);
        view.focus_pane(2, window, cx);
        let second_path = model
            .read(cx)
            .session()
            .resolve("second.md")
            .expect("second path");
        let second = view
            .open_file(&second_path, None, window, cx)
            .expect("second");
        (first, second, model)
    });
    let initialized = workbench_rpc(
        &view,
        cx,
        31,
        "initialize",
        json!({"protocolVersion":"2025-06-18","clientInfo":{"name":"activity-agent"}}),
    );
    assert!(initialized.get("result").is_some(), "{initialized}");
    let left = view
        .read_with(cx, |view, _| view.editor_in_pane(0, first).cloned())
        .expect("left");
    let right = view
        .read_with(cx, |view, _| view.editor_in_pane(1, first).cloned())
        .expect("right");
    let unrelated = view
        .read_with(cx, |view, _| view.editor_in_pane(2, second).cloned())
        .expect("unrelated");
    left.update(cx, |editor, cx| {
        editor.set_projection(ProjectionPolicy::RawSource, cx);
    });
    assert_eq!(
        left.read_with(cx, |editor, cx| editor.projection(cx)),
        ProjectionPolicy::RawSource
    );
    assert_eq!(
        right.read_with(cx, |editor, cx| editor.projection(cx)),
        ProjectionPolicy::LiveWysiwyg
    );

    let read = workbench_tool(&view, cx, 31, "doc_read", json!({"path":"first.md"}));
    let revision = read["revision"].as_u64().expect("revision");
    let applied = workbench_tool(
        &view,
        cx,
        31,
        "doc_apply_edits",
        json!({"path":"first.md","expected_revision":revision,"edits":[
            {"range":{"start":7,"end":10},"replacement":"好"}
        ]}),
    );
    assert_eq!(applied["status"], "applied");
    for editor in [&left, &right] {
        let decorations = editor.read_with(cx, |editor, cx| editor.agent_decorations(cx));
        assert_eq!(decorations.len(), 1);
        assert_eq!(decorations[0].client, "activity-agent");
        assert_eq!(
            decorations[0].range,
            BufferOffset::new(7)..BufferOffset::new(10)
        );
    }
    assert!(
        unrelated
            .read_with(cx, |editor, cx| editor.agent_decorations(cx))
            .is_empty()
    );

    let read = workbench_tool(&view, cx, 31, "doc_read", json!({"path":"first.md"}));
    let revision = read["revision"].as_u64().expect("revision");
    workbench_tool(
        &view,
        cx,
        31,
        "doc_apply_edits",
        json!({"path":"first.md","expected_revision":revision,"edits":[
            {"range":{"start":0,"end":0},"replacement":"🙂"}
        ]}),
    );
    for editor in [&left, &right] {
        let decorations = editor.read_with(cx, |editor, cx| editor.agent_decorations(cx));
        assert_eq!(decorations.len(), 2);
        assert_eq!(
            decorations[0].range,
            BufferOffset::new(11)..BufferOffset::new(14)
        );
        assert_eq!(
            decorations[1].range,
            BufferOffset::ZERO..BufferOffset::new(4)
        );
    }
    let latest_revision = model.read_with(cx, |model, _| {
        model
            .latest_agent_activity()
            .expect("latest activity")
            .revision
    });
    model.update(cx, |model, cx| {
        model
            .update_document(first, cx, |document| {
                document.commit(
                    None,
                    &Transaction::new(vec![TextEdit::insert(BufferOffset::new(4), "你")]),
                    None,
                    Timestamp::from_millis(99),
                )
            })
            .expect("document")
            .expect("user edit");
    });
    for editor in [&left, &right] {
        let decorations = editor.read_with(cx, |editor, cx| editor.agent_decorations(cx));
        assert_eq!(
            decorations.len(),
            2,
            "a user edit is not new Agent activity"
        );
        assert_eq!(
            decorations[0].range,
            BufferOffset::new(14)..BufferOffset::new(17)
        );
        assert_eq!(
            decorations[1].range,
            BufferOffset::ZERO..BufferOffset::new(4)
        );
    }
    assert!(
        unrelated
            .read_with(cx, |editor, cx| editor.agent_decorations(cx))
            .is_empty()
    );
    assert_eq!(
        model.read_with(cx, |model, _| model
            .latest_agent_activity()
            .expect("latest")
            .revision),
        latest_revision,
        "ordinary edits never replace the Agent activity status"
    );

    cx.run_until_parked();
    for editor in [&left, &right] {
        let dirty = editor.update(cx, |editor, cx| {
            assert!(editor.expire_agent_decorations_at(
                std::time::Instant::now() + std::time::Duration::from_secs(6),
                cx,
            ));
            editor.dirty()
        });
        assert!(dirty.contains(DirtyFlags::DECORATIONS));
        assert!(!dirty.contains(DirtyFlags::LAYOUT));
        assert!(
            editor
                .read_with(cx, |editor, cx| editor.agent_decorations(cx))
                .is_empty()
        );
    }
    cx.run_until_parked();
    for editor in [&left, &right] {
        let stats = editor.read_with(cx, |editor, _| editor.stats());
        assert_eq!(
            stats.layouts, 0,
            "decoration-only expiry shaped text: {stats:?}"
        );
        assert_eq!(stats.agent_decorations, 0);
    }

    model.update(cx, |model, cx| {
        model.report_live_error("transport 🙂", cx);
    });
    view.update_in(cx, |view, window, cx| view.open_settings(window, cx));
    let settings = view.read_with(cx, |view, _| view.settings().clone());
    settings.update(cx, |settings, cx| {
        settings.select_section(pica_ui::settings::SettingsSection::Mcp, cx);
    });
    cx.simulate_resize(gpui::size(gpui::px(1000.0), gpui::px(900.0)));
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    for selector in [
        "settings-mcp-live-clients:1",
        "settings-mcp-pending-reviews:0",
        "settings-mcp-live-error:transport 🙂",
    ] {
        assert!(cx.debug_bounds(selector).is_some(), "missing {selector}");
    }
    let latest = pica_ui::i18n::text(
        "status.agent_applied",
        &[
            ("client".to_owned(), "activity-agent".to_owned()),
            ("path".to_owned(), "first.md".to_owned()),
        ],
        "activity-agent modified first.md",
    );
    let selector =
        Box::leak(format!("settings-mcp-latest-agent-activity:{latest}").into_boxed_str());
    assert!(cx.debug_bounds(selector).is_some(), "missing {selector}");
}

#[gpui::test]
fn releasing_an_editor_untracks_its_agent_decorations(cx: &mut TestAppContext) {
    let fx = fixture(cx, WriteMode::AutoApply);
    cx.update(|cx| {
        pica_ui::components::init(cx);
        enable_plugins(cx);
    });
    let slot: std::rc::Rc<std::cell::RefCell<Option<Entity<pica_ui::EditorView>>>> =
        Default::default();
    let out = std::rc::Rc::clone(&slot);
    let model = fx.model.clone();
    let doc = fx.doc;
    let (_, cx) = cx.add_window_view(move |window, cx| {
        let editor = pica_ui::EditorView::open(&model, doc, window, cx).expect("editor");
        *out.borrow_mut() = Some(editor.clone());
        pica_ui::components::window_root(editor, window, cx)
    });
    let editor = slot.borrow_mut().take().expect("editor");
    editor.update(cx, |editor, cx| {
        editor.highlight_review_range(
            "release-agent",
            BufferOffset::ZERO..BufferOffset::new(5),
            cx,
        );
    });
    let tracks = editor.read_with(cx, |editor, _| editor.agent_decoration_tracks());
    assert_eq!(tracks.len(), 1);
    drop(editor);
    cx.update(|_, _| {});
    cx.run_until_parked();
    cx.update(|window, _| window.remove_window());
    cx.run_until_parked();
    fx.model.read_with(cx, |model, _| {
        let document = model.document(fx.doc).expect("document");
        for track in tracks {
            assert!(document.tracked(track).is_none());
        }
    });
}

#[gpui::test]
fn ready_hunks_navigate_and_disconnect_preserves_review_without_decorations(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("first.md"), "你🙂abc\n").expect("first");
    cx.update(|cx| {
        pica_ui::components::init(cx);
        enable_plugins(cx);
    });
    let slot: std::rc::Rc<std::cell::RefCell<Option<Entity<WorkbenchView>>>> = Default::default();
    let out = std::rc::Rc::clone(&slot);
    let (_, cx) = cx.add_window_view(move |window, cx| {
        let view = cx.new(|cx| WorkbenchView::new(window, cx));
        *out.borrow_mut() = Some(view.clone());
        pica_ui::components::window_root(view, window, cx)
    });
    let view = slot.borrow_mut().take().expect("workbench");
    let (doc, model) = view.update_in(cx, |view, window, cx| {
        view.open_folder(dir.path(), window, cx).expect("folder");
        let model = view.model().expect("model").clone();
        model.update(cx, |model, _| model.set_mcp_mode(WriteMode::ReviewRequired));
        let path = model.read(cx).session().resolve("first.md").expect("path");
        let doc = view.open_file(&path, None, window, cx).expect("document");
        (doc, model)
    });
    let initialized = workbench_rpc(
        &view,
        cx,
        32,
        "initialize",
        json!({"protocolVersion":"2025-06-18","clientInfo":{"name":"navigation-agent"}}),
    );
    assert!(initialized.get("result").is_some(), "{initialized}");
    let read = workbench_tool(&view, cx, 32, "doc_read", json!({"path":"first.md"}));
    let pending = workbench_tool(
        &view,
        cx,
        32,
        "doc_apply_edits",
        json!({"path":"first.md","expected_revision":read["revision"],"edits":[
            {"range":{"start":7,"end":10},"replacement":"好"}
        ]}),
    );
    assert_eq!(pending["status"], "pending_review");
    let proposal = pica_mcp::ProposalId::new(pending["proposal_id"].as_u64().expect("proposal"));
    view.update_in(cx, |view, window, cx| view.open_review(window, cx));
    let review = view
        .read_with(cx, |view, _| view.review().cloned())
        .expect("review");
    review.update(cx, |review, cx| review.select(proposal, cx));
    assert!(review.update(cx, |review, cx| review.reveal_hunk(0, cx)));
    let editor = view
        .read_with(cx, |view, _| view.active_editor().cloned())
        .expect("editor");
    assert_eq!(editor.read_with(cx, |editor, _| editor.document_id()), doc);
    let decorations = editor.read_with(cx, |editor, cx| editor.agent_decorations(cx));
    assert_eq!(decorations.len(), 1);
    assert_eq!(decorations[0].client, "navigation-agent");
    assert_eq!(
        decorations[0].range,
        BufferOffset::new(7)..BufferOffset::new(10)
    );
    assert_eq!(
        model.read_with(cx, |model, _| model
            .session()
            .document_path(doc)
            .cloned()
            .expect("path")
            .to_string()),
        "first.md"
    );

    model.update(cx, |model, cx| {
        model
            .update_document(doc, cx, |document| {
                document.commit(
                    None,
                    &Transaction::new(vec![TextEdit::insert(BufferOffset::ZERO, "你🙂")]),
                    None,
                    Timestamp::from_millis(100),
                )
            })
            .expect("document")
            .expect("user edit");
    });
    assert!(!review.update(cx, |review, cx| review.reveal_hunk(0, cx)));
    assert!(review.read_with(cx, |review, _| review.error().is_some()));
    let decorations = editor.read_with(cx, |editor, cx| editor.agent_decorations(cx));
    assert_eq!(decorations.len(), 1, "stale navigation added no new range");
    assert_eq!(
        decorations[0].range,
        BufferOffset::new(14)..BufferOffset::new(17)
    );

    view.update(cx, |view, cx| view.end_live_ipc(999, cx));
    assert_eq!(
        editor
            .read_with(cx, |editor, cx| editor.agent_decorations(cx))
            .len(),
        1,
        "an unrelated desktop IPC disconnect clears nothing"
    );
    view.update(cx, |view, cx| view.end_live_ipc(32, cx));
    assert!(
        editor
            .read_with(cx, |editor, cx| editor.agent_decorations(cx))
            .is_empty()
    );
    assert_eq!(
        model.read_with(cx, |model, _| model.server().proposals().count()),
        1
    );
    assert!(model.read_with(cx, |model, _| {
        model.document(doc).expect("document").can_undo()
    }));
}

#[gpui::test]
fn reviewer_acceptance_notifies_both_panes_with_the_author_and_one_undo(cx: &mut TestAppContext) {
    use pica_mcp::{LiveAgent, LiveMessage};

    let dir = tempfile::tempdir().expect("temp dir");
    let note = dir.path().join("笔记 🙂.md");
    let before = "旧稿🙂\r\n";
    std::fs::write(&note, before).expect("write");
    cx.update(|cx| {
        pica_ui::components::init(cx);
        enable_plugins(cx);
    });
    let slot = std::rc::Rc::new(std::cell::RefCell::new(None));
    let out = slot.clone();
    let (_, cx) = cx.add_window_view(move |window, cx| {
        let view = cx.new(|cx| WorkbenchView::new(window, cx));
        *out.borrow_mut() = Some(view.clone());
        pica_ui::components::window_root(view, window, cx)
    });
    let view = slot.borrow_mut().take().expect("workbench");
    let (doc, model) = view.update_in(cx, |view, window, cx| {
        view.open_folder(dir.path(), window, cx).expect("folder");
        let doc = view
            .open_file_named("笔记 🙂.md", window, cx)
            .expect("document");
        view.split_right(window, cx);
        let model = view.model().expect("model").clone();
        model.update(cx, |model, _| {
            model.set_mcp_policy(WriteMode::ReviewRequired, true)
        });
        (doc, model)
    });
    let panes = [0, 1].map(|pane| {
        view.read_with(cx, |view, _| view.editor_in_pane(pane, doc).cloned())
            .expect("editor")
    });
    panes[0].update(cx, |editor, cx| {
        editor.set_projection(ProjectionPolicy::RawSource, cx)
    });

    let mut call = |session, agent: LiveAgent, method: &str, params: Value| {
        let request = json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}).to_string();
        let message = model.update(cx, |model, cx| {
            model.defer_live_session(session, agent, &request, cx)
        });
        let LiveMessage::Response(Some(response)) = message else {
            panic!("expected a response");
        };
        serde_json::from_str::<Value>(&response).expect("JSON")["result"].clone()
    };
    let author = LiveAgent::Author("a".into());
    let reviewer = LiveAgent::Reviewer("b".into());
    for (session, agent, name) in [(1, &author, "起草"), (2, &reviewer, "检查")] {
        assert!(
            call(
                session,
                agent.clone(),
                "initialize",
                json!({
                    "protocolVersion":"2025-06-18", "clientInfo":{"name":name},
                })
            )
            .is_object()
        );
    }
    let note_args = json!({"path":"笔记 🙂.md"});
    let read = call(
        1,
        author.clone(),
        "tools/call",
        json!({"name":"doc_read", "arguments":note_args}),
    );
    let pending = call(
        1,
        author,
        "tools/call",
        json!({"name":"doc_apply_edits","arguments":{
            "path":"笔记 🙂.md", "expected_revision":read["structuredContent"]["revision"],
            "edits":[{"range":{"start":0,"end":3},"replacement":"新"}]
        }}),
    );
    let id = pending["structuredContent"]["proposal_id"]
        .as_u64()
        .expect("proposal ID");
    let page = call(
        2,
        reviewer.clone(),
        "tools/call",
        json!({"name":"proposal_read","arguments":{
            "proposal_id":id
        }}),
    );
    let receipt = call(
        2,
        reviewer,
        "tools/call",
        json!({"name":"proposal_accept", "arguments":{
            "proposal_id":id,
            "expected_plan_hash":page["structuredContent"]["plan_hash"],
            "expected_base_revisions":page["structuredContent"]["base_revisions"],
        }}),
    );
    assert_eq!(receipt["structuredContent"]["state"], "accepted");
    assert_eq!(
        receipt["structuredContent"]["resolved_by"]["client"],
        "检查"
    );
    assert_eq!(std::fs::read_to_string(&note).expect("text"), "新稿🙂\r\n");
    for pane in panes {
        let decorations = pane.read_with(cx, |editor, cx| editor.agent_decorations(cx));
        assert_eq!(decorations.len(), 1);
        assert_eq!(decorations[0].client, "起草");
        assert_eq!(
            decorations[0].range,
            BufferOffset::ZERO..BufferOffset::new(3)
        );
    }
    model.update(cx, |model, cx| {
        model
            .update_document(doc, cx, |document| document.undo(None))
            .expect("document")
            .expect("undo")
            .expect("one transaction");
    });
    model.read_with(cx, |model, _| {
        let document = model.document(doc).expect("document");
        assert_eq!(document.text().to_string(), before);
        assert!(!document.can_undo());
    });
}
