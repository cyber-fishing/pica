//! Exact, sequential Agent review pages and their real-window keyboard/scroll flow.

#![allow(
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests fail loudly with the JSON-RPC response"
)]

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{
    AppContext as _, ElementId, Entity, ScrollDelta, TestAppContext, VisualTestContext, point, px,
    size,
};
use gpui_kit::test::TestWindowExt as _;
use pica_buffer::{BufferOffset, TextEdit, Timestamp, Transaction};
use pica_mcp::{McpError, McpServer, PreviewStatus, ServerConfig, WriteMode};
use pica_ui::components::{self};
use pica_ui::{ReviewError, ReviewPanel, ReviewSession, Theme, WorkspaceModel};
use pica_workspace::{DocumentId, WorkspaceConfig, WorkspaceSession};
use serde_json::{Value, json};

struct Fixture {
    _dir: tempfile::TempDir,
    model: Entity<WorkspaceModel>,
    doc: DocumentId,
}

fn fixture(cx: &mut TestAppContext, source: &str) -> Fixture {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("doc.md"), source).expect("write");
    let mut workspace =
        WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).expect("open");
    let doc = workspace
        .open_document(&workspace.resolve("doc.md").expect("resolve"))
        .expect("open document");
    let server = McpServer::new(
        workspace,
        ServerConfig {
            mode: WriteMode::ReviewRequired,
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
        json!({"protocolVersion":"2025-06-18","clientInfo":{"name":"review-panel-test"}}),
    );
    assert!(response.get("result").is_some(), "{response}");
    fixture
}

fn rpc(fx: &Fixture, cx: &mut TestAppContext, method: &str, params: Value) -> Value {
    let request = json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}).to_string();
    let response = fx
        .model
        .update(cx, |model, cx| model.handle_live_message(&request, cx))
        .expect("response");
    serde_json::from_str(&response).expect("JSON")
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

fn revision(fx: &Fixture, cx: &mut TestAppContext) -> u64 {
    tool(fx, cx, "doc_read", json!({"path":"doc.md"}))["revision"]
        .as_u64()
        .expect("revision")
}

fn propose_at_revision(fx: &Fixture, cx: &mut TestAppContext, revision: u64, edits: Vec<Value>) {
    let pending = tool(
        fx,
        cx,
        "doc_apply_edits",
        json!({"path":"doc.md","expected_revision":revision,"edits":edits}),
    );
    assert_eq!(pending["isError"], false, "{pending}");
    assert_eq!(pending["status"], "pending_review", "{pending}");
}

fn replacement_edits(count: usize, prefix: &str) -> Vec<Value> {
    (0..count)
        .map(|index| {
            json!({"range":{"start":index * 2,"end":index * 2 + 1},"replacement":format!("{prefix}{index}")})
        })
        .collect()
}

fn insert_user_text(fx: &Fixture, cx: &mut TestAppContext, text: &str) {
    fx.model.update(cx, |model, cx| {
        model
            .update_document(fx.doc, cx, |document| {
                document.commit(
                    None,
                    &Transaction::new(vec![TextEdit::insert(BufferOffset::ZERO, text)]),
                    None,
                    Timestamp::from_millis(1),
                )
            })
            .expect("document")
            .expect("commit");
    });
}

fn text(fx: &Fixture, cx: &mut TestAppContext) -> String {
    fx.model.read_with(cx, |model, _| {
        model.document(fx.doc).expect("document").text().to_string()
    })
}

fn proposal_count(fx: &Fixture, cx: &mut TestAppContext) -> usize {
    fx.model
        .read_with(cx, |model, _| model.server().proposals().count())
}

fn read_to_terminal(review: &Entity<ReviewPanel>, cx: &mut TestAppContext) {
    for _ in 0..128 {
        if !review.read_with(cx, |panel, _| panel.review_session().has_next()) {
            return;
        }
        review
            .update(cx, |panel, cx| panel.next_page(cx))
            .expect("next exact page");
    }
    panic!("review did not reach a terminal page within its bounded test budget");
}

#[gpui::test]
fn the_65th_edit_sentinel_requires_the_terminal_page_and_exact_hash(cx: &mut TestAppContext) {
    let source = "a\n".repeat(65);
    let fx = fixture(cx, &source);
    let revision = revision(&fx, cx);
    propose_at_revision(&fx, cx, revision, replacement_edits(65, "r"));
    let review = cx.new(|cx| ReviewPanel::new(fx.model.clone(), cx));
    let (id, hash) = review.read_with(cx, |panel, _| {
        let manifest = &panel.manifests()[0];
        assert_eq!(manifest.edit_count, 65);
        let page = panel.review_session().page().expect("first page");
        assert_eq!(page.hunks.len(), 64);
        assert!(page.next_cursor.is_some());
        assert!(panel.accept_disabled());
        (manifest.id, manifest.plan_hash.clone())
    });

    let incomplete = review
        .update(cx, |panel, cx| panel.accept(id, cx))
        .expect_err("the unvisited 65th edit blocks panel acceptance");
    assert_eq!(incomplete, ReviewError::ReviewIncomplete(id));
    let blank = ReviewSession::default();
    let incomplete = fx
        .model
        .update(cx, |model, cx| model.accept_proposal(id, &hash, &blank, cx))
        .expect_err("a programmatic call cannot bypass review completion");
    assert_eq!(incomplete, ReviewError::ReviewIncomplete(id));
    assert_eq!(text(&fx, cx), source);
    assert_eq!(proposal_count(&fx, cx), 1);

    review
        .update(cx, |panel, cx| panel.next_page(cx))
        .expect("65th edit page");
    review.read_with(cx, |panel, _| {
        let page = panel.review_session().page().expect("terminal page");
        assert_eq!(page.hunks.len(), 1);
        assert_eq!(page.hunks[0].edit_index, 64);
        assert_eq!(page.hunks[0].after, "r64");
        assert!(page.next_cursor.is_none());
        assert!(!panel.accept_disabled());
    });
    let reviewed = review.read_with(cx, |panel, _| panel.review_session().clone());
    let wrong = fx
        .model
        .update(cx, |model, cx| {
            model.accept_proposal(id, "wrong-hash", &reviewed, cx)
        })
        .expect_err("a completed review cannot authorize another plan hash");
    assert_eq!(wrong, ReviewError::Mcp(McpError::PlanHashMismatch(id)));
    assert_eq!(text(&fx, cx), source);
    assert_eq!(proposal_count(&fx, cx), 1);

    review
        .update(cx, |panel, cx| panel.accept(id, cx))
        .expect("exact terminal review and hash accept");
    let expected = (0..65)
        .map(|index| format!("r{index}\n"))
        .collect::<String>();
    assert_eq!(text(&fx, cx), expected);
    assert_eq!(proposal_count(&fx, cx), 0);
}

#[gpui::test]
fn continuation_pages_reconstruct_every_cjk_byte_without_synthetic_text(cx: &mut TestAppContext) {
    let source = "汉字🙂".repeat(1_200);
    let replacement = "替换后的精确内容🙂".repeat(900);
    let fx = fixture(cx, &source);
    let revision = revision(&fx, cx);
    propose_at_revision(
        &fx,
        cx,
        revision,
        vec![json!({"range":{"start":0,"end":source.len()},"replacement":replacement})],
    );
    let review = cx.new(|cx| ReviewPanel::new(fx.model.clone(), cx));
    let id = review.read_with(cx, |panel, _| panel.manifests()[0].id);
    let mut before = String::new();
    let mut after = String::new();
    let mut pages = 0;
    let mut saw_continuation = false;

    loop {
        let (chunks, has_next, history) = review.read_with(cx, |panel, _| {
            let session = panel.review_session();
            (
                session.page().expect("page").hunks.clone(),
                session.has_next(),
                session.cursor_history_len(),
            )
        });
        pages += 1;
        assert!(pages < 128, "continuation stream must terminate");
        assert!(!chunks.is_empty());
        assert!(chunks.len() <= 64);
        assert!(history <= ReviewSession::CURSOR_HISTORY_LIMIT);
        let combined = chunks
            .iter()
            .map(|hunk| hunk.before.len() + hunk.after.len())
            .sum::<usize>();
        assert!(combined <= 8 << 10, "page text budget: {combined}");
        for hunk in chunks {
            assert_eq!(hunk.edit_index, 0);
            saw_continuation |= hunk.before_offset.get() > 0 || hunk.after_offset.get() > 0;
            assert_eq!(hunk.before_offset.get(), before.len());
            assert_eq!(hunk.after_offset.get(), after.len());
            let before_end = before.len() + hunk.before.len();
            let after_end = after.len() + hunk.after.len();
            assert_eq!(hunk.before, source[before.len()..before_end]);
            assert_eq!(hunk.after, replacement[after.len()..after_end]);
            assert_eq!(hunk.before_complete, before_end == source.len());
            assert_eq!(hunk.after_complete, after_end == replacement.len());
            before.push_str(&hunk.before);
            after.push_str(&hunk.after);
        }
        if !has_next {
            break;
        }
        assert!(review.read_with(cx, |panel, _| panel.accept_disabled()));
        review
            .update(cx, |panel, cx| panel.next_page(cx))
            .expect("continuation page");
    }

    assert!(pages > 1, "the fixture must exceed 8 KiB");
    assert!(saw_continuation, "the continuation label case must occur");
    assert_eq!(before, source);
    assert_eq!(after, replacement);
    review.read_with(cx, |panel, _| assert!(!panel.accept_disabled()));
    review
        .update(cx, |panel, cx| panel.accept(id, cx))
        .expect("accept the fully reconstructed exact review");
    assert_eq!(text(&fx, cx), replacement);
}

#[gpui::test]
fn completion_hashes_and_cursors_are_not_reused_across_proposals(cx: &mut TestAppContext) {
    let fx = fixture(cx, &"a\n".repeat(65));
    let revision = revision(&fx, cx);
    propose_at_revision(&fx, cx, revision, replacement_edits(65, "first-"));
    propose_at_revision(&fx, cx, revision, replacement_edits(65, "second-"));
    let review = cx.new(|cx| ReviewPanel::new(fx.model.clone(), cx));
    let (first, second, first_hash, second_hash) = review.read_with(cx, |panel, _| {
        assert_eq!(panel.manifests().len(), 2);
        assert_eq!(panel.manifests()[0].edit_count, 65);
        assert_eq!(panel.manifests()[1].edit_count, 65);
        (
            panel.manifests()[0].id,
            panel.manifests()[1].id,
            panel.manifests()[0].plan_hash.clone(),
            panel.manifests()[1].plan_hash.clone(),
        )
    });
    assert_ne!(first_hash, second_hash);
    read_to_terminal(&review, cx);
    let first_review = review.read_with(cx, |panel, _| {
        assert!(!panel.accept_disabled());
        panel.review_session().clone()
    });

    review.update(cx, |panel, cx| panel.select(second, cx));
    review.read_with(cx, |panel, _| {
        assert_eq!(panel.review_session().page_number(), Some(1));
        assert_eq!(panel.review_session().cursor_history_len(), 1);
        assert!(panel.accept_disabled());
    });
    let error = fx
        .model
        .update(cx, |model, cx| {
            model.accept_proposal(second, &second_hash, &first_review, cx)
        })
        .expect_err("another proposal's terminal review is not transferable");
    assert_eq!(error, ReviewError::ReviewIncomplete(second));
    let error = fx
        .model
        .update(cx, |model, cx| {
            model.accept_proposal(second, &first_hash, &first_review, cx)
        })
        .expect_err("another proposal's hash is not transferable");
    assert_eq!(error, ReviewError::Mcp(McpError::PlanHashMismatch(second)));
    let error = review
        .update(cx, |panel, cx| panel.accept(second, cx))
        .expect_err("selecting resets completion even with two pages cached earlier");
    assert_eq!(error, ReviewError::ReviewIncomplete(second));
    assert_eq!(proposal_count(&fx, cx), 2);

    review.update(cx, |panel, cx| panel.select(first, cx));
    review.read_with(cx, |panel, _| {
        assert_eq!(panel.review_session().page_number(), Some(1));
        assert_eq!(panel.review_session().cursor_history_len(), 1);
        assert!(
            panel.accept_disabled(),
            "switching back starts a fresh review"
        );
    });
    read_to_terminal(&review, cx);
    review.update(cx, |panel, cx| panel.select(second, cx));
    read_to_terminal(&review, cx);
    review
        .update(cx, |panel, cx| panel.accept(second, cx))
        .expect("the second proposal's own complete review accepts");
    assert_eq!(proposal_count(&fx, cx), 1);
    review.read_with(cx, |panel, _| {
        assert_eq!(panel.selected(), Some(first));
        assert_eq!(panel.review_session().cursor_history_len(), 1);
        assert!(panel.accept_disabled());
        assert!(matches!(
            panel.manifests()[0].status,
            PreviewStatus::Stale { .. }
        ));
    });
}

#[gpui::test]
fn stale_completion_disables_and_programmatic_acceptance_fails_before_apply(
    cx: &mut TestAppContext,
) {
    let fx = fixture(cx, "base\n");
    let revision = revision(&fx, cx);
    propose_at_revision(
        &fx,
        cx,
        revision,
        vec![json!({"range":{"start":0,"end":4},"replacement":"agent"})],
    );
    let review = cx.new(|cx| ReviewPanel::new(fx.model.clone(), cx));
    let (id, hash) = review.read_with(cx, |panel, _| {
        assert!(!panel.accept_disabled());
        (
            panel.manifests()[0].id,
            panel.manifests()[0].plan_hash.clone(),
        )
    });
    insert_user_text(&fx, cx, "user ");
    let reviewed = review.read_with(cx, |panel, _| {
        assert!(matches!(
            panel.manifests()[0].status,
            PreviewStatus::Stale { .. }
        ));
        assert!(panel.accept_disabled());
        assert_eq!(
            panel.accept_block_reason().as_deref(),
            Some(pica_ui::i18n::tr("review.stale_reason").as_ref())
        );
        panel.review_session().clone()
    });
    let error = fx
        .model
        .update(cx, |model, cx| {
            model.accept_proposal(id, &hash, &reviewed, cx)
        })
        .expect_err("terminal completion does not make a stale proposal applicable");
    assert_eq!(error, ReviewError::Stale(id));
    let error = review
        .update(cx, |panel, cx| panel.accept(id, cx))
        .expect_err("the panel enforces the same stale gate");
    assert_eq!(error, ReviewError::Stale(id));
    assert_eq!(text(&fx, cx), "user base\n");
    assert_eq!(proposal_count(&fx, cx), 1);
    review
        .update(cx, |panel, cx| panel.reject(id, cx))
        .expect("Reject remains available for stale proposals");
    assert_eq!(proposal_count(&fx, cx), 0);
}

fn frame(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
}

fn activate(cx: &mut VisualTestContext, id: impl Into<ElementId>) {
    let id = id.into();
    let mut reached = false;
    for _ in 0..256 {
        reached = cx.update(|window, cx| {
            if window.find(id.clone()).focused() == Some(true) {
                true
            } else {
                window.press("tab", cx);
                false
            }
        });
        if reached {
            break;
        }
    }
    assert!(reached, "Tab must reach {id:?}");
    cx.update(|window, cx| window.press("enter", cx));
    frame(cx);
}

#[gpui::test]
fn narrow_cjk_review_has_independent_scrolling_and_keyboard_controls(cx: &mut TestAppContext) {
    review_controls(cx, Theme::light(), pica_settings::Language::English, 260.0);
}

#[gpui::test]
fn dark_chinese_review_keeps_keyboard_controls_reachable_at_520_pixels(cx: &mut TestAppContext) {
    review_controls(
        cx,
        Theme::dark(),
        pica_settings::Language::SimplifiedChinese,
        520.0,
    );
}

fn review_controls(
    cx: &mut TestAppContext,
    theme: Theme,
    language: pica_settings::Language,
    width: f32,
) {
    let source = "中文🙂".repeat(900);
    let fx = fixture(cx, &source);
    let revision = revision(&fx, cx);
    for proposal in 0..6 {
        propose_at_revision(
            &fx,
            cx,
            revision,
            vec![
                json!({"range":{"start":0,"end":source.len()},"replacement":format!("{proposal}-{}", "新内容🙂".repeat(700))}),
            ],
        );
    }
    cx.update(|cx| {
        components::init(cx);
        pica_ui::i18n::install(language, cx);
        theme.install(cx);
        cx.set_reduce_motion(true);
    });
    let slot = Rc::new(RefCell::new(None));
    let model = fx.model.clone();
    let out = Rc::clone(&slot);
    let (_, visual) = cx.add_window_view(move |window, cx| {
        let review = cx.new(|cx| ReviewPanel::new(model, cx));
        *out.borrow_mut() = Some(review.clone());
        components::window_root(review, window, cx)
    });
    let cx = visual;
    cx.simulate_resize(size(px(width), px(520.0)));
    frame(cx);
    let review = slot.borrow_mut().take().expect("review panel");
    let second = review.read_with(cx, |panel, _| panel.manifests()[1].id);
    activate(cx, ("agent-proposal", second.get()));
    assert_eq!(
        review.read_with(cx, |panel, _| panel.selected()),
        Some(second)
    );
    assert_eq!(
        cx.update(|window, _| window.find("agent-accept").disabled()),
        Some(true)
    );
    assert_eq!(
        cx.update(|window, _| window.find("agent-previous").disabled()),
        Some(true)
    );

    let fixed_accept = cx.update(|window, _| window.find("agent-accept").bounds());
    let fixed_pagination = cx.update(|window, _| window.find("agent-next").bounds());
    let diff_before = review.read_with(cx, |panel, _| panel.diff_scroll_offset());
    cx.update(|window, cx| {
        window.scroll(
            "agent-proposals",
            ScrollDelta::Pixels(point(px(0.0), px(-10_000.0))),
            cx,
        );
    });
    let list_after = review.read_with(cx, |panel, _| {
        let handle = panel.list_scroll();
        assert!(handle.max_offset().y > px(0.0));
        panel.list_scroll_offset()
    });
    assert!(list_after.y < px(0.0), "the complete proposal list scrolls");
    assert_eq!(
        review.read_with(cx, |panel, _| panel.diff_scroll_offset()),
        diff_before,
        "list scrolling does not move the diff"
    );

    cx.update(|window, cx| {
        window.scroll(
            "agent-diff",
            ScrollDelta::Pixels(point(px(0.0), px(-100_000.0))),
            cx,
        );
    });
    let (diff_after, max_y) = review.read_with(cx, |panel, _| {
        let max = panel.diff_scroll().max_offset();
        (panel.diff_scroll_offset(), max.y)
    });
    assert!(
        max_y > px(0.0),
        "long CJK content has a reachable vertical tail"
    );
    assert!(diff_after.y < px(0.0));
    assert!(
        (diff_after.y + max_y).abs() <= px(1.0),
        "a large wheel reaches the exact tail: offset={diff_after:?}, max={max_y:?}"
    );
    assert_eq!(
        review.read_with(cx, |panel, _| panel.list_scroll_offset()),
        list_after,
        "diff scrolling does not move the proposal list"
    );
    assert_eq!(
        cx.update(|window, _| window.find("agent-accept").bounds()),
        fixed_accept,
        "Accept stays fixed outside the diff viewport"
    );
    assert_eq!(
        cx.update(|window, _| window.find("agent-next").bounds()),
        fixed_pagination,
        "pagination stays fixed outside the diff viewport"
    );

    activate(cx, "agent-next");
    assert_eq!(
        review.read_with(cx, |panel, _| panel.review_session().page_number()),
        Some(2)
    );
    activate(cx, "agent-previous");
    assert_eq!(
        review.read_with(cx, |panel, _| panel.review_session().page_number()),
        Some(1)
    );
    for _ in 0..32 {
        if !review.read_with(cx, |panel, _| panel.review_session().has_next()) {
            break;
        }
        activate(cx, "agent-next");
    }
    review.read_with(cx, |panel, _| {
        assert!(!panel.review_session().has_next());
        assert!(!panel.accept_disabled());
    });
    activate(cx, "agent-accept");
    assert_eq!(proposal_count(&fx, cx), 5);
    let selected = review.read_with(cx, |panel, _| panel.selected().expect("next proposal"));
    activate(cx, "agent-reject");
    assert_eq!(proposal_count(&fx, cx), 4);
    assert_ne!(
        review.read_with(cx, |panel, _| panel.selected()),
        Some(selected),
        "Reject resolves the keyboard-selected proposal"
    );
}

#[gpui::test]
fn a_reviewer_decision_is_visible_after_the_pending_list_is_empty(cx: &mut TestAppContext) {
    use pica_mcp::{DecisionActor, LiveAgent, LiveMessage, ProposalState};

    let fx = fixture(cx, "base\n");
    let base = revision(&fx, cx);
    let author = LiveAgent::Author("aaa123".into());
    for request in [
        json!({
            "jsonrpc":"2.0","id":1,"method":"initialize",
            "params":{"protocolVersion":"2025-06-18","clientInfo":{"name":"起草"}}
        }),
        json!({
            "jsonrpc":"2.0","id":2,"method":"tools/call","params":{
                "name":"doc_apply_edits","arguments":{
                    "path":"doc.md","expected_revision":base,
                    "edits": replacement_edits(1, "proposed")
                }
            }
        }),
    ] {
        let message = fx.model.update(cx, |model, cx| {
            model.defer_live_session(2, author.clone(), &request.to_string(), cx)
        });
        assert!(matches!(message, LiveMessage::Response(Some(_))));
    }
    let (id, hash) = fx.model.read_with(cx, |model, _| {
        let proposal = model.server().proposals().next().expect("pending");
        (proposal.id, proposal.plan_hash().to_owned())
    });
    cx.update(|cx| {
        components::init(cx);
        pica_ui::i18n::install(pica_settings::Language::SimplifiedChinese, cx);
        Theme::dark().install(cx);
        cx.set_reduce_motion(true);
    });
    let panel_model = fx.model.clone();
    let (_, visual) = cx.add_window_view(move |window, cx| {
        let review = cx.new(|cx| ReviewPanel::new(panel_model, cx));
        components::window_root(review, window, cx)
    });
    visual.simulate_resize(size(px(520.0), px(610.0)));
    frame(visual);

    let mut call = |method, params| {
        let req = json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}).to_string();
        let message = fx.model.update(visual, |model, cx| {
            model.defer_live_session(1, LiveAgent::Reviewer("bbb123".into()), &req, cx)
        });
        let LiveMessage::Response(Some(response)) = message else {
            panic!("expected immediate response");
        };
        serde_json::from_str::<Value>(&response).expect("JSON")
    };
    assert!(
        call(
            "initialize",
            json!({
                "protocolVersion":"2025-06-18", "clientInfo":{"name":"审核员"}
            })
        )["result"]
            .is_object()
    );
    fx.model.update(visual, |model, _| {
        model.set_mcp_policy(WriteMode::ReviewRequired, true)
    });
    // The Live call and the visible Review Center are backed by the same proposal store.
    let reject = json!({
        "jsonrpc":"2.0", "id":2, "method":"tools/call",
        "params":{"name":"proposal_reject", "arguments":{
            "proposal_id":id.get(), "expected_plan_hash":hash, "reason":"请核对来源🙂"
        }}
    })
    .to_string();
    let message = fx.model.update(visual, |model, cx| {
        model.defer_live_session(1, LiveAgent::Reviewer("bbb123".into()), &reject, cx)
    });
    let LiveMessage::Response(Some(response)) = message else {
        panic!("expected reject response");
    };
    let response: Value = serde_json::from_str(&response).expect("JSON");
    assert_eq!(response["result"]["structuredContent"]["state"], "rejected");
    frame(visual);
    assert!(visual.update(|window, _| window.find(("agent-review-decision", id.get())).visible()));
    let decisions = fx
        .model
        .read_with(visual, |model, _| model.server().recent_review_decisions(5));
    assert_eq!(decisions.len(), 1);
    assert_eq!(decisions[0].state, ProposalState::Rejected);
    assert!(
        matches!(&decisions[0].actor, DecisionActor::Reviewer { client, .. } if client == "审核员")
    );
    assert_eq!(decisions[0].reason.as_deref(), Some("请核对来源🙂"));
}
